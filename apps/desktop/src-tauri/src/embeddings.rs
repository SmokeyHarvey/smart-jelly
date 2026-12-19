//! On-device sentence embeddings via `NLContextualEmbedding`
//! (NaturalLanguage.framework) -- a real transformer-based contextual
//! embedding model built into macOS. Zero download of our own, zero
//! network calls to anything outside Apple's own OS asset delivery. This
//! is what makes real semantic search (architecture doc §2.6/§5.2's
//! LanceDB-backed retrieval) possible, replacing keyword-only `LIKE`
//! matching.
//!
//! One real nuance, not glossed over: the model's *assets* can require a
//! one-time download from Apple the first time this runs on a given Mac --
//! the same mechanism Siri/dictation/Live Text models use. That's Apple
//! provisioning its own model files, not any user data leaving the device,
//! but it does mean the very first embedding call on a fresh machine
//! blocks on that download and needs network access to complete once.
//!
//! Sentence vectors are produced by mean-pooling the model's per-token
//! vectors (`NLContextualEmbeddingResult` only exposes token-level output;
//! there's no built-in "sentence embedding" call) -- a standard, widely
//! used pooling technique, not a novel approximation.

// Windows has no on-device encoder. Memory search does not need one: it
// embeds through the cloud path (`openai::embed_batch`). Only the mail
// shadow classifier calls `embed` here, and it already treats an empty
// vector as "no prediction", so Windows returns empty rather than a
// made-up vector.
#[cfg(target_os = "macos")]
use objc2::rc::Retained;
#[cfg(target_os = "macos")]
use objc2_foundation::{NSArray, NSNumber, NSRange, NSString};
#[cfg(target_os = "macos")]
use objc2_natural_language::{NLContextualEmbedding, NLLanguageEnglish};
#[cfg(target_os = "macos")]
use std::cell::RefCell;
#[cfg(target_os = "macos")]
use std::sync::mpsc;
#[cfg(target_os = "macos")]
use std::sync::{Mutex, OnceLock};

/// Which of Apple's script-specific encoders a piece of text belongs to.
///
/// Two models, deliberately not one. `NLContextualEmbedding` ships a Latin
/// model (20 languages) and a Devanagari one (hi, mr, bn, ur, pa-Guru, ta
/// and more), both 512-dimension and both provisioned on demand by Apple
/// rather than bundled -- so multilingual costs no app size and sends
/// nothing off the device.
///
/// They are SEPARATE VECTOR SPACES. Equal width does not make vectors
/// comparable across models, so each vector records the space it came
/// from and searches stay inside it. The gain is that Hindi becomes
/// findable in Hindi, where today it is not findable by meaning at all
/// (measured -0.003 similarity through the English encoder). The limit is
/// that an English query still will not surface a Hindi document; true
/// cross-lingual retrieval needs one jointly trained model, which means a
/// several-hundred-megabyte download.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Script {
    Latin,
    Devanagari,
}

impl Script {
    /// The tag stored beside each vector so a search never compares
    /// across spaces.
    pub fn tag(self) -> &'static str {
        match self {
            Script::Latin => "latin",
            Script::Devanagari => "deva",
        }
    }
}

/// Picks the encoder by counting characters, not by understanding the
/// text -- Unicode ranges are shape, and shape-matching is not the thing
/// that belongs to a model.
///
/// Devanagari wins on a meaningful minority rather than a majority: a
/// mixed message ("kal meeting hai, मैं 5 बजे आऊंगा") is better served by
/// the model that can read the part the English one cannot. Romanised
/// Marathi and Hindi -- "Mi sangto mummy la" -- are Latin characters and
/// correctly route to the Latin model, which covers them about as well as
/// anything does.
pub fn detect_script(text: &str) -> Script {
    let mut deva = 0usize;
    let mut letters = 0usize;
    for c in text.chars() {
        if c.is_alphabetic() {
            letters += 1;
            if matches!(c, '\u{0900}'..='\u{097F}' | '\u{A8E0}'..='\u{A8FF}') {
                deva += 1;
            }
        }
    }
    if letters > 0 && deva * 5 >= letters {
        Script::Devanagari
    } else {
        Script::Latin
    }
}

#[cfg(target_os = "macos")]
pub struct Embedder {
    model: Retained<NLContextualEmbedding>,
    pub dimension: usize,
    script: Script,
}

// SAFETY: `NLContextualEmbedding` is documented by Apple as safe to use
// from any thread once loaded. Access is additionally serialized through
// the `Mutex<Embedder>` in `embedder()` regardless.
#[cfg(target_os = "macos")]
unsafe impl Send for Embedder {}

#[cfg(target_os = "macos")]
fn embedder() -> &'static Mutex<Embedder> {
    static CELL: OnceLock<Mutex<Embedder>> = OnceLock::new();
    CELL.get_or_init(|| Mutex::new(Embedder::load()))
}

/// The Devanagari encoder, loaded on first use.
///
/// Separate cell from the Latin one so an app that never sees Devanagari
/// never pays to provision or hold it, and so a failure to obtain the
/// asset degrades to "Hindi is not semantically searchable" -- exactly
/// today's behaviour -- instead of breaking embedding for everything.
#[cfg(target_os = "macos")]
fn deva_embedder() -> &'static Mutex<Option<Embedder>> {
    static CELL: OnceLock<Mutex<Option<Embedder>>> = OnceLock::new();
    CELL.get_or_init(|| Mutex::new(Embedder::load_for_script(Script::Devanagari)))
}

#[cfg(target_os = "macos")]
impl Embedder {
    /// Loads the encoder for `script`, requesting the asset from Apple if
    /// it is not on the machine yet.
    ///
    /// Returns `None` rather than panicking: a missing Devanagari asset
    /// (no network on first run, an OS without it) must leave the rest of
    /// the app working. `load` keeps panicking for Latin, which is not
    /// optional -- without it nothing is searchable at all.
    fn load_for_script(script: Script) -> Option<Self> {
        let ns_script = match script {
            Script::Latin => unsafe { objc2_natural_language::NLScriptLatin }?,
            Script::Devanagari => unsafe { objc2_natural_language::NLScriptDevanagari }?,
        };
        let model = unsafe { NLContextualEmbedding::contextualEmbeddingWithScript(ns_script) }?;
        if !unsafe { model.hasAvailableAssets() } {
            println!("[embeddings] requesting {} assets from Apple (one-time)", script.tag());
            // The runloop is PUMPED, not blocked.
            //
            // `requestEmbeddingAssetsWithCompletionHandler` delivers its
            // completion through this thread's runloop, so waiting on a
            // channel deadlocks the very mechanism that would deliver the
            // answer. Measured 2026-09-13: a 130-second blocking wait
            // reported `available=false` while the download had in fact
            // succeeded -- `hasAvailableAssets` was true immediately
            // afterwards. Every fresh install would have concluded the
            // asset was unavailable and silently stayed monolingual.
            let done = std::rc::Rc::new(RefCell::new(None::<bool>));
            let writer = done.clone();
            let handler = block2::RcBlock::new(move |result, _error: *mut objc2_foundation::NSError| {
                *writer.borrow_mut() =
                    Some(result == objc2_natural_language::NLContextualEmbeddingAssetsResult::Available);
            });
            unsafe { model.requestEmbeddingAssetsWithCompletionHandler(&handler) };
            let deadline = std::time::Instant::now() + ASSET_REQUEST_TIMEOUT;
            while done.borrow().is_none() && std::time::Instant::now() < deadline {
                unsafe {
                    let rl = objc2_foundation::NSRunLoop::currentRunLoop();
                    let until = objc2_foundation::NSDate::dateWithTimeIntervalSinceNow(0.25);
                    rl.runUntilDate(&until);
                }
            }
            // Trust the model over the callback: a timeout with the asset
            // present is still a success.
            let ok = done.borrow().unwrap_or(false) || unsafe { model.hasAvailableAssets() };
            println!("[embeddings] {} assets available={ok}", script.tag());
            if !ok {
                return None;
            }
        }
        unsafe { model.loadWithError() }.ok()?;
        let dimension = unsafe { model.dimension() } as usize;
        println!("[embeddings] {} encoder ready, dimension={dimension}", script.tag());
        Some(Self { model, dimension, script })
    }

    fn load() -> Self {
        let language =
            unsafe { NLLanguageEnglish }.expect("NLLanguageEnglish constant unavailable");
        let model = unsafe { NLContextualEmbedding::contextualEmbeddingWithLanguage(language) }
            .expect("NLContextualEmbedding unavailable for English on this system");

        if !unsafe { model.hasAvailableAssets() } {
            println!(
                "[embeddings] model assets not present yet -- requesting from Apple \
                 (one-time on-device provisioning, needs network access this once)"
            );
            let (tx, rx) = mpsc::channel::<bool>();
            let handler = block2::RcBlock::new(move |result, _error: *mut objc2_foundation::NSError| {
                let _ = tx.send(result == objc2_natural_language::NLContextualEmbeddingAssetsResult::Available);
            });
            unsafe { model.requestEmbeddingAssetsWithCompletionHandler(&handler) };
            let ok = rx.recv().unwrap_or(false);
            println!("[embeddings] asset provisioning finished, available={ok}");
        }

        unsafe { model.loadWithError() }.expect("failed to load NLContextualEmbedding model");
        let dimension = unsafe { model.dimension() } as usize;
        println!("[embeddings] NLContextualEmbedding ready, dimension={dimension}");
        Self { model, dimension, script: Script::Latin }
    }

    /// Mean-pooled sentence vector for `text`. Fails closed to an
    /// all-zero vector (rather than panicking the capture thread) on any
    /// model error or empty input -- an embedding failure shouldn't take
    /// down capture, it should just make that one piece of content
    /// unfindable by semantic search until it's re-embedded.
    pub fn embed(&self, text: &str) -> Vec<f32> {
    // ObjC/AX calls autorelease on this thread; without a pool per call,
    // every walk leaks (live 2026-08-25: 1.3M NSValue / 1.1M CFString alive,
    // RSS 183MB -> 740MB in ten minutes).
    objc2::rc::autoreleasepool(|_| {
        if text.trim().is_empty() {
            return vec![0.0; self.dimension];
        }
        let ns_text = NSString::from_str(text);
        // The language handed to the model must belong to the model, or it
        // silently returns nothing useful -- which is precisely how Hindi
        // measured -0.003 through the English encoder.
        let language = match self.script {
            Script::Latin => unsafe { NLLanguageEnglish },
            Script::Devanagari => unsafe { objc2_natural_language::NLLanguageHindi },
        };

        let result = match unsafe {
            self.model
                .embeddingResultForString_language_error(&ns_text, language)
        } {
            Ok(r) => r,
            Err(_) => return vec![0.0; self.dimension],
        };

        if unsafe { result.sequenceLength() } == 0 {
            return vec![0.0; self.dimension];
        }

        let dim = self.dimension;
        let sum = std::rc::Rc::new(RefCell::new(vec![0.0f64; dim]));
        let count = std::rc::Rc::new(RefCell::new(0usize));
        let sum_writer = sum.clone();
        let count_writer = count.clone();

        let full_range = NSRange::new(0, ns_text.length());
        let block = block2::RcBlock::new(
            move |vector: std::ptr::NonNull<NSArray<NSNumber>>,
                  _range: NSRange,
                  _stop: std::ptr::NonNull<objc2::runtime::Bool>| {
                let arr = unsafe { vector.as_ref() };
                let mut s = sum_writer.borrow_mut();
                for (i, num) in arr.iter().enumerate().take(dim) {
                    s[i] += num.floatValue() as f64;
                }
                *count_writer.borrow_mut() += 1;
            },
        );
        unsafe { result.enumerateTokenVectorsInRange_usingBlock(full_range, &block) };

        let n = (*count.borrow()).max(1) as f64;
        let pooled: Vec<f32> = sum.borrow().iter().map(|v| (v / n) as f32).collect();
        pooled
    
    })
}
}

/// Longest text handed to `NLContextualEmbedding`. The model runs
/// per-token and this module mean-pools the result, so cost is linear in
/// length while the *information* saturates fast -- averaging 1,500 token
/// vectors produces a blurrier anchor than averaging 300. Measured live
/// 2026-08-25: 6KB terminal captures were the app's CPU profile.
///
/// Real tradeoff, not a free win: content past this cap is not in the
/// vector, so semantic search can only find such an event through its
/// earlier text. Exact-keyword recall is unaffected -- FTS5 indexes the
/// whole `events.content` either way (`storage.rs`'s `events_fts`).
/// How long to wait for Apple to provision an encoder's assets.
#[cfg(target_os = "macos")]
const ASSET_REQUEST_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(180);

const MAX_EMBED_CHARS: usize = 1200;

/// The text an EVENT is embedded as: its header (app and window title)
/// prepended to its content.
///
/// Contextual chunk headers, the highest benefit-per-line finding of the
/// RAG_Techniques analysis (2026-09-05): a chunk embedded with its
/// document context scores dramatically better against real queries
/// (the repo measured a rerank score moving 0.10 -> 0.92 from a header
/// alone, +27.9% end-to-end on its benchmark). The repo pays an LLM
/// call per document to invent the header; ours was already sitting in
/// the events table. Queries stay embedded bare -- the asymmetry is the
/// point, headers enrich the document side only.
pub fn embeddable_event_text(app_name: &str, window_title: Option<&str>, content: &str) -> String {
    match window_title {
        Some(title) if !title.trim().is_empty() => format!("{app_name} — {title}
{content}"),
        _ => format!("{app_name}
{content}"),
    }
}

/// Embeds `text` with whichever encoder matches its script, returning the
/// vector and the space it belongs to.
///
/// The tag is not decoration: the Latin and Devanagari models are
/// independently trained, so their vectors are not comparable even though
/// both are 512 wide. Storing the space alongside the vector is what stops
/// a search silently ranking Hindi against English and returning
/// confident nonsense.
pub fn embed_tagged(text: &str) -> (Vec<f32>, &'static str) {
    let capped: String = if text.chars().count() > MAX_EMBED_CHARS {
        text.chars().take(MAX_EMBED_CHARS).collect()
    } else {
        text.to_string()
    };
    // No encoder off the Mac: an empty vector is the "could not embed"
    // answer callers already handle (never a fake vector).
    #[cfg(not(target_os = "macos"))]
    return (Vec::new(), detect_script(&capped).tag());
    #[cfg(target_os = "macos")]
    return match detect_script(&capped) {
        Script::Devanagari => {
            // Falls back to the Latin encoder when the asset is missing.
            // That reproduces today's behaviour (Hindi stored but not
            // semantically findable) rather than losing the content, and
            // the tag still says which space produced the vector.
            let guard = deva_embedder().lock().unwrap();
            if let Some(e) = guard.as_ref() {
                return (e.embed(&capped), Script::Devanagari.tag());
            }
            drop(guard);
            (embedder().lock().unwrap().embed(&capped), Script::Latin.tag())
        }
        Script::Latin => (embedder().lock().unwrap().embed(&capped), Script::Latin.tag()),
    };
}

pub fn embed(text: &str) -> Vec<f32> {
    embed_tagged(text).0
}

/// Through the Latin encoder whatever the script: one vector space, for
/// an index that holds them all (`openai::embed_batch` with no account).
pub fn embed_latin(text: &str) -> Vec<f32> {
    let capped: String = text.chars().take(MAX_EMBED_CHARS).collect();
    #[cfg(not(target_os = "macos"))]
    return {
        let _ = capped;
        Vec::new()
    };
    #[cfg(target_os = "macos")]
    return embedder().lock().unwrap_or_else(|e| e.into_inner()).embed(&capped);
}

pub fn dimension() -> usize {
    #[cfg(target_os = "macos")]
    return embedder().lock().unwrap().dimension;
    // Zero says "no on-device encoder here". The vector store never asks:
    // it opens at the cloud model's width.
    #[cfg(not(target_os = "macos"))]
    return 0;
}

/// Cosine similarity, the standard metric for comparing sentence-embedding
/// vectors (magnitude-invariant, unlike raw dot product or distance).
///
/// No longer test-only: the mail classifier's k-NN shadow needs it in
/// production to compare a new email against previously-labelled ones.
pub fn cosine_similarity(a: &[f32], b: &[f32]) -> f32 {
    if a.len() != b.len() || a.is_empty() {
        return 0.0;
    }
    let dot: f32 = a.iter().zip(b).map(|(x, y)| x * y).sum();
    let norm_a: f32 = a.iter().map(|x| x * x).sum::<f32>().sqrt();
    let norm_b: f32 = b.iter().map(|x| x * x).sum::<f32>().sqrt();
    if norm_a == 0.0 || norm_b == 0.0 {
        return 0.0;
    }
    dot / (norm_a * norm_b)
}

// These run Apple's encoder, so they only build on the Mac.
#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;

    /// The open app's search (`openai::embed_batch` with no account): one
    /// space, widened to the index's width, and meaning still ranks.
    #[test]
    fn the_open_apps_vectors_rank_by_meaning_at_the_index_width() {
        let pad = |t: &str| {
            let mut v = embed_latin(t);
            v.resize(crate::openai::EMBED_DIMENSION, 0.0);
            v
        };
        let q = pad("submit the sitemap in Google Search Console");
        let near = pad("Search Console: the sitemap.xml was submitted and read by Google");
        let far = pad("Lunch with Priya on Friday at the Italian place");
        assert_eq!(q.len(), crate::openai::EMBED_DIMENSION);
        assert!(cosine_similarity(&q, &near) > cosine_similarity(&q, &far), "near {} far {}", cosine_similarity(&q, &near), cosine_similarity(&q, &far));
    }

    /// Does the encoder work on the languages this corpus is actually
    /// written in?
    ///
    /// `NLLanguageEnglish` is hardcoded in both the model load and every
    /// `embed` call, while the captured conversations are substantially
    /// Hinglish and Marathi. That does not fail loudly -- it produces
    /// weaker vectors and semantic search quietly returns worse results,
    /// which is the kind of degradation nobody reports as a bug.
    ///
    /// Measured as a GAP, not an absolute: what matters is whether a
    /// related pair scores meaningfully higher than an unrelated one.
    /// English is the control, and the same paraphrase is posed three
    /// ways because they are genuinely different problems:
    ///
    ///  - **Latin-script Hinglish** ("kal market jana hai") -- how most
    ///    of this corpus is actually typed. An English tokenizer at
    ///    least sees familiar characters here.
    ///  - **Devanagari** -- a script the English model may have barely
    ///    seen, where degradation should be worst.
    ///
    /// Reports rather than asserts a threshold: the useful output is the
    /// three gaps side by side, and a pass/fail bar invented here would
    /// be a number with no evidence behind it. If the Hinglish or
    /// Devanagari gap collapses toward zero, a multilingual encoder is
    /// the largest retrieval win available and everything else in the
    /// RAG plan sits downstream of it.
    ///
    /// `cargo test --lib multilingual_embedding_gap -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn multilingual_embedding_gap() {
        // (label, a, b-related, c-unrelated)
        let cohorts: &[(&str, &str, &str, &str)] = &[
            (
                "english (control)",
                "I am going to the market tomorrow to buy vegetables",
                "tomorrow I have to go to the market for vegetables",
                "quarterly revenue projections for the eastern sales region",
            ),
            (
                "hinglish (latin script)",
                "kal market jana hai sabzi lene ke liye",
                "mujhe kal sabzi kharidne market jana padega",
                "eastern region ka quarterly revenue projection nikalna hai",
            ),
            (
                "hindi (devanagari)",
                "मैं कल बाज़ार जा रहा हूँ सब्ज़ी लेने",
                "कल मुझे सब्ज़ी खरीदने बाज़ार जाना है",
                "पूर्वी क्षेत्र के लिए तिमाही राजस्व का अनुमान",
            ),
            (
                "marathi (devanagari)",
                "मी उद्या भाजी घ्यायला बाजारात जाणार आहे",
                "उद्या मला भाजी आणण्यासाठी बाजारात जायचे आहे",
                "पूर्व विभागासाठी तिमाही महसुलाचा अंदाज",
            ),
        ];

        println!("\n{:<26} {:>8} {:>10} {:>8}", "COHORT", "RELATED", "UNRELATED", "GAP");
        let mut control_gap = 0.0f32;
        for (label, a, b, c) in cohorts {
            let (va, vb, vc) = (embed(a), embed(b), embed(c));
            if va.iter().all(|v| *v == 0.0) {
                println!("{label:<26}  (embedding failed -- model unavailable for this text)");
                continue;
            }
            let related = cosine_similarity(&va, &vb);
            let unrelated = cosine_similarity(&va, &vc);
            let gap = related - unrelated;
            if label.starts_with("english") {
                control_gap = gap;
            }
            let note = if control_gap > 0.0 && !label.starts_with("english") {
                let share = gap / control_gap * 100.0;
                format!("  {share:.0}% of the English gap")
            } else {
                String::new()
            };
            println!("{label:<26} {related:>8.3} {unrelated:>10.3} {gap:>8.3}{note}");
        }
        println!(
            "\nA gap near the English control means the encoder handles that script fine.\n\
             A gap collapsing toward zero means related and unrelated text look equally similar --\n\
             semantic search on that content is close to random, and a multilingual encoder is the\n\
             single largest retrieval improvement available.\n"
        );
    }

    // Real integration test against the live on-device model -- not a
    // mock. Confirms this actually produces meaningful semantic vectors,
    // not just that the FFI compiles.
    #[test]
    fn semantically_similar_sentences_are_closer_than_unrelated_ones() {
        let a = embed("the cat sat on the warm windowsill in the afternoon sun");
        let b = embed("a kitten was resting on the sunny window ledge");
        let c = embed("quarterly revenue projections for the eastern sales region");

        assert_eq!(a.len(), dimension());
        assert!(a.iter().any(|&v| v != 0.0), "embedding should not be all zeros");

        let sim_related = cosine_similarity(&a, &b);
        let sim_unrelated = cosine_similarity(&a, &c);
        println!("sim_related={sim_related} sim_unrelated={sim_unrelated}");
        assert!(
            sim_related > sim_unrelated,
            "expected the cat/kitten sentences to be more similar to each other \
             than to the unrelated sales sentence (got related={sim_related}, \
             unrelated={sim_unrelated})"
        );
    }

    /// Does Apple ship a Devanagari embedding model, and can it share an
    /// index with the English one?
    ///
    /// Decides a real architectural question. The shipped encoder is
    /// pinned to `NLLanguageEnglish`, which measured Devanagari as inert
    /// (-0.003 similarity), so Hindi content is stored and cannot be found
    /// by meaning. The alternatives are a bundled Core ML/MLX model (a
    /// 100-400 MB dependency) or sending every captured screen to a cloud
    /// embedding API (which ends the local-only guarantee). If Apple
    /// provides this on-device, neither is necessary.
    ///
    /// `dimension` is the part that decides the architecture, not mere
    /// availability: two models of different width cannot share one vector
    /// table, so a match means one index, and a mismatch means either a
    /// second table or a per-language index with no cross-language search.
    /// `cargo test --lib probe_devanagari -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn probe_devanagari_embedding_support() {
        use objc2_natural_language::{NLScriptDevanagari, NLScriptLatin};

        for (label, script) in [("Latin (shipped)", unsafe { NLScriptLatin }), ("Devanagari", unsafe { NLScriptDevanagari })] {
            let Some(script) = script else {
                println!("  {label:<18} script constant unavailable");
                continue;
            };
            let Some(model) = (unsafe { NLContextualEmbedding::contextualEmbeddingWithScript(script) }) else {
                println!("  {label:<18} NO MODEL for this script");
                continue;
            };
            let has = unsafe { model.hasAvailableAssets() };
            let dim = unsafe { model.dimension() };
            let maxlen = unsafe { model.maximumSequenceLength() };
            let ident = unsafe { model.modelIdentifier() };
            let langs = unsafe { model.languages() };
            println!(
                "  {label:<18} assets={has}  dimension={dim}  max_seq_len={maxlen}\n\
                 {:<20} id={ident}\n{:<20} languages={} ({} total)",
                "", "", langs.iter().take(6).map(|l| l.to_string()).collect::<Vec<_>>().join(", "), langs.len()
            );
        }
    }

    /// Does routing by script actually make Hindi findable?
    ///
    /// The number to beat is -0.003: that is what two RELATED Devanagari
    /// sentences scored against each other through the English encoder --
    /// indistinguishable from noise, which is why Hindi content is stored
    /// today and cannot be retrieved by meaning.
    ///
    /// Asserts the shape that matters for retrieval, not an absolute
    /// score: related must outrank unrelated by a clear margin. An
    /// absolute threshold would just encode whatever this machine's model
    /// revision happens to produce.
    /// `cargo test --lib devanagari_routing -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn devanagari_routing_makes_hindi_searchable() {
        let query = "मीटिंग कितने बजे है?";
        let related = "कल की मीटिंग शाम 5 बजे रखी है।";
        let unrelated = "आपका ऑर्डर कल डिलीवर हो जाएगा।";

        assert_eq!(detect_script(query), Script::Devanagari);
        assert_eq!(detect_script("Mi sangto mummy la"), Script::Latin, "romanised Marathi is Latin script");
        assert_eq!(detect_script("kal meeting hai, मैं 5 बजे आऊंगा"), Script::Devanagari, "mixed text routes to the model that can read both");

        let (q, qt) = embed_tagged(query);
        let (r, rt) = embed_tagged(related);
        let (u, ut) = embed_tagged(unrelated);
        println!("  spaces: query={qt} related={rt} unrelated={ut}");
        if qt != "deva" {
            eprintln!("skipping: Devanagari assets unavailable on this machine");
            return;
        }
        let sim = |a: &[f32], b: &[f32]| -> f32 {
            let dot: f32 = a.iter().zip(b).map(|(x, y)| x * y).sum();
            let na: f32 = a.iter().map(|x| x * x).sum::<f32>().sqrt();
            let nb: f32 = b.iter().map(|x| x * x).sum::<f32>().sqrt();
            if na == 0.0 || nb == 0.0 { 0.0 } else { dot / (na * nb) }
        };
        let s_rel = sim(&q, &r);
        let s_unrel = sim(&q, &u);
        println!("  related={s_rel:.3}  unrelated={s_unrel:.3}  (English encoder scored related at -0.003)");
        assert!(
            s_rel > s_unrel,
            "a related Hindi sentence must outrank an unrelated one: related={s_rel} unrelated={s_unrel}"
        );
        assert!(s_rel > 0.2, "related Hindi should score meaningfully above noise, got {s_rel}");
    }

    /// Is `available=false` Apple's answer, or our own blocked thread?
    ///
    /// `requestEmbeddingAssetsWithCompletionHandler` is asynchronous. The
    /// existing provisioning code blocks on a channel while waiting, which
    /// is fine only if the completion block is delivered on some other
    /// thread. If it needs the calling thread's runloop, blocking that
    /// thread guarantees the callback never arrives -- and the result is
    /// indistinguishable from Apple refusing the asset.
    ///
    /// This pumps the runloop instead of blocking it. If the answer flips,
    /// the provisioning code is wrong; if it stays false, the asset really
    /// is unavailable here and the multilingual plan needs rethinking.
    /// `cargo test --lib probe_asset_request -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn probe_asset_request_with_runloop_pumped() {
        use objc2_natural_language::NLScriptDevanagari;
        let Some(script) = (unsafe { NLScriptDevanagari }) else {
            println!("  no Devanagari script constant");
            return;
        };
        let Some(model) = (unsafe { NLContextualEmbedding::contextualEmbeddingWithScript(script) }) else {
            println!("  no Devanagari model");
            return;
        };
        println!("  hasAvailableAssets before = {}", unsafe { model.hasAvailableAssets() });

        let done = std::rc::Rc::new(RefCell::new(None::<bool>));
        let writer = done.clone();
        let handler = block2::RcBlock::new(move |result, _error: *mut objc2_foundation::NSError| {
            *writer.borrow_mut() =
                Some(result == objc2_natural_language::NLContextualEmbeddingAssetsResult::Available);
        });
        unsafe { model.requestEmbeddingAssetsWithCompletionHandler(&handler) };

        // Pump this thread's runloop rather than blocking it.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(180);
        while done.borrow().is_none() && std::time::Instant::now() < deadline {
            unsafe {
                let rl = objc2_foundation::NSRunLoop::currentRunLoop();
                let until = objc2_foundation::NSDate::dateWithTimeIntervalSinceNow(0.25);
                rl.runUntilDate(&until);
            }
        }
        println!("  completion fired = {:?}", done.borrow());
        println!("  hasAvailableAssets after  = {}", unsafe { model.hasAvailableAssets() });
    }


    /// Does one multilingual space actually beat two separate ones?
    ///
    /// The on-device encoders cannot answer an English question about a
    /// Hindi document at all -- separate models, incomparable vectors, no
    /// ranking possible between them. A single multilingual model can, and
    /// that is the property worth paying $0.02 per million tokens for.
    ///
    /// Also checks the thing that caused the whole chunking detour: a
    /// 12,000-character capture must be embedded WHOLE, not truncated at
    /// the 256-token ceiling.
    /// `cargo test --lib cloud_embedding_probe -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn cloud_embedding_probe() {
        let sim = |a: &[f32], b: &[f32]| -> f32 {
            let dot: f32 = a.iter().zip(b).map(|(x, y)| x * y).sum();
            let na: f32 = a.iter().map(|x| x * x).sum::<f32>().sqrt();
            let nb: f32 = b.iter().map(|x| x * x).sum::<f32>().sqrt();
            if na == 0.0 || nb == 0.0 { 0.0 } else { dot / (na * nb) }
        };

        let texts: Vec<String> = vec![
            "What time is the meeting?".into(),                       // 0 en query
            "कल की मीटिंग शाम 5 बजे रखी है।".into(),                      // 1 hi, same topic
            "आपका ऑर्डर कल डिलीवर हो जाएगा।".into(),                     // 2 hi, unrelated
            "Mi sangto mummy la".into(),                              // 3 romanised marathi
            format!("{} auditor appointment within 30 days of incorporation.", "filler ".repeat(2000)), // 4 long tail
        ];
        // Same priming the other live probes get: the key lives in
        // encrypted settings, not the environment.
        if !crate::deliberation::is_available() {
            eprintln!("skipping: no reasoning backend reachable");
            return;
        }
        let vecs = match crate::openai::embed_batch(&texts) {
            Ok(v) => v,
            Err(e) => {
                eprintln!("skipping: {}", e.0);
                return;
            }
        };
        assert_eq!(vecs.len(), texts.len());
        assert_eq!(vecs[0].len(), crate::openai::EMBED_DIMENSION);

        let cross_related = sim(&vecs[0], &vecs[1]);
        let cross_unrelated = sim(&vecs[0], &vecs[2]);
        println!("\n  CROSS-LINGUAL (English query vs Hindi documents)");
        println!("    related   {cross_related:.3}");
        println!("    unrelated {cross_unrelated:.3}");
        assert!(
            cross_related > cross_unrelated,
            "an English question must rank the Hindi document about the same topic above an unrelated one -- \
             this is precisely what two separate on-device encoders cannot do"
        );

        // The tail of a long document must be reachable.
        let tail_query = crate::openai::embed_batch(&["statutory auditor deadline".to_string()]).unwrap();
        let tail = sim(&tail_query[0], &vecs[4]);
        let noise = sim(&tail_query[0], &vecs[2]);
        println!("\n  LONG DOCUMENT (fact sits ~12,000 chars in)");
        println!("    matching  {tail:.3}");
        println!("    unrelated {noise:.3}");
        assert!(
            tail > noise,
            "a fact at the end of a long capture must be findable -- at the on-device encoder's \
             256-token limit it would have been invisible"
        );
    }
}
