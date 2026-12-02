//! A scorecard for the judgement, not the plumbing.
//!
//! Every fix so far has been "this one case now works", which is an
//! anecdote rather than a capability. Twice on 2026-08-31 the model was
//! probed and found already correct -- multi-task extraction and a file
//! delivery both resolved perfectly -- while the feature was broken in
//! front of the user, because plumbing never handed the model the thread.
//! Without a measurement there is no way to tell those two failures apart,
//! and no way to answer "is it getting smarter?" with anything but an
//! opinion.
//!
//! So: a fixed set of cases taken from real conversations, each with the
//! answer a person would give, run against the live model end to end.
//! Deliberately includes what should produce *nothing* -- a task list is
//! only trustworthy if silence is as reliable as detection, and a system
//! that finds everything by inventing things is worse than one that
//! misses.
//!
//! Run: `cargo test -p jellysync-desktop --lib evals -- --ignored --nocapture`

/// The faithfulness judge -- RAG order #6, copied in spirit from the
/// best methodology in the RAG_Techniques repo's evaluation folder and
/// sharpened by our own live failure (the "dustpan": a context answer
/// that embellished a detail the messages never contained).
///
/// Binary by design: an answer is faithful only if it can be DEDUCED
/// from the context. The two subtle cases are spelled out in the
/// prompt because naive judges pass both: an answer that is factually
/// right but came from the model's own knowledge scores 0, and a
/// context that merely CONTAINS a term without asserting the claim
/// scores 0.
pub const FAITHFULNESS_INSTRUCTIONS: &str = r#"You judge whether an ANSWER can be deduced from a CONTEXT. You do not care whether the answer is factually correct in the real world -- only whether the context supports it.

Reply with a single JSON object: {"reasoning": "<one or two sentences>", "faithful": true|false}

Rules, with examples:
- If the answer states something the context says: faithful.
- If the answer is TRUE in the real world but the context does not state it, the model answered from its own knowledge: NOT faithful. (Context: "we discussed the demo timing" / Answer: "the demo is at 4pm" -> false, the time is not in the context.)
- If the context merely contains a word without asserting the claim: NOT faithful. (Context mentions "Paris" in a list of cities / Answer: "Paris is the capital of France" -> false, the context never asserts it.)
- If the answer adds specific details -- names, numbers, objects -- absent from the context: NOT faithful. (Context: "Price 19900" / Answer: "the dustpan costs 19900" -> false, no dustpan in the context.)
- Reason FIRST, then decide. When genuinely uncertain, decide false: a wrongly-failed answer costs a re-check, a wrongly-passed one costs trust."#;

pub struct FaithfulnessVerdict {
    pub faithful: bool,
    pub reasoning: String,
}

pub fn judge_faithfulness(context: &str, answer: &str) -> Result<FaithfulnessVerdict, String> {
    let prompt = format!("CONTEXT:
{context}

ANSWER:
{answer}");
    let raw = crate::deliberation::judge_json(FAITHFULNESS_INSTRUCTIONS, &prompt).map_err(|e| e.0)?;
    let v: serde_json::Value =
        serde_json::from_str(raw.trim()).map_err(|e| format!("judge JSON unparseable: {e}: {raw}"))?;
    Ok(FaithfulnessVerdict {
        faithful: v.get("faithful").and_then(|b| b.as_bool()).unwrap_or(false),
        reasoning: v
            .get("reasoning")
            .and_then(|r| r.as_str())
            .unwrap_or("")
            .to_string(),
    })
}



#[cfg(test)]
mod tests {
    use crate::deliberation;
    use crate::storage::Message;
    use crate::tasks::ExtractedTask;
    use crate::eval_grade::dag_check;


    /// The DAG grader runs in CI with no model: it must pass clean output
    /// and catch each structural failure class. This is the deterministic
    /// half of the eval harness (the model-graded half stays behind
    /// `#[ignore]` because it needs a live model).
    #[test]
    fn dag_check_catches_structural_failures() {
        let lines = &[
            "[Arnav] Please share your resume",
            "[You] yes sharing in a while",
            "[Arnav] Also share the notion link",
        ];
        let ok = |desc: &str, sl: &str| ExtractedTask {
            description: desc.into(),
            deadline_label: None,
            deadline_ts: None,
            confidence: "high".into(),
            reasoning: None,
            source_line: Some(sl.into()),
        };

        // Clean output -- both citations are verbatim input fragments.
        let good = vec![
            ok("Send the resume to Arnav", "Please share your resume"),
            ok("Share the notion link", "Also share the notion link"),
        ];
        assert!(dag_check(&good, lines).passed, "clean output must pass");

        // Invented citation -> caught.
        let invented = vec![ok("Do the thing", "some line the model made up")];
        assert!(!dag_check(&invented, lines).passed, "invented source_line must fail");

        // Literal "null" -> caught.
        let nulled = vec![ok("Do the thing", "null")];
        assert!(!dag_check(&nulled, lines).passed, "literal null source_line must fail");

        // Missing citation -> caught.
        let mut missing = ok("Do the thing", "");
        missing.source_line = None;
        assert!(!dag_check(&[missing], lines).passed, "missing source_line must fail");

        // Duplicate descriptions -> caught.
        let dupes = vec![
            ok("Send the resume", "Please share your resume"),
            ok("send the resume", "Please share your resume"),
        ];
        assert!(!dag_check(&dupes, lines).passed, "duplicate descriptions must fail");

        // Empty description -> caught.
        let empty = vec![ok("   ", "Please share your resume")];
        assert!(!dag_check(&empty, lines).passed, "empty description must fail");
    }

    /// A thread, and what should come out of it.
    struct ExtractionCase {
        name: &'static str,
        /// `(direction, text)`, oldest first.
        thread: &'static [(&'static str, &'static str)],
        /// Substrings that must each appear in some extracted description.
        expect: &'static [&'static str],
        /// How many tasks a person would write down.
        expect_count: usize,
    }

    /// An open task plus what happened next.
    struct ResolutionCase {
        name: &'static str,
        task: &'static str,
        thread: &'static [(&'static str, &'static str)],
        should_close: bool,
    }

    /// Drawn from the user's own WhatsApp threads, including the exact
    /// wording that has caused wrong behaviour before.
    const EXTRACTION: &[ExtractionCase] = &[
        ExtractionCase {
            name: "two requests in one batch",
            thread: &[
                ("incoming", "Hi"),
                ("incoming", "Please share your resume"),
                ("outgoing", "yes sharing in a while"),
                ("incoming", "Also share the notion link to proof of work"),
                ("outgoing", "ok"),
            ],
            expect: &["resume", "notion"],
            expect_count: 2,
        },
        ExtractionCase {
            name: "short request with a deadline",
            thread: &[
                ("incoming", "Hi"),
                ("incoming", "Please share the new workflow by tomorrow"),
                ("outgoing", "ok I will try"),
            ],
            expect: &["workflow"],
            expect_count: 1,
        },
        ExtractionCase {
            name: "the reader is the one asking",
            thread: &[("outgoing", "Send me your email id"), ("incoming", "let me check")],
            expect: &[],
            expect_count: 0,
        },
        ExtractionCase {
            name: "chatter with nothing asked",
            thread: &[
                ("incoming", "haha that was funny"),
                ("outgoing", "yeah"),
                ("incoming", "see you around"),
            ],
            expect: &[],
            expect_count: 0,
        },
        ExtractionCase {
            name: "marketing blast",
            thread: &[(
                "incoming",
                "Exclusive offer just for you! Flat 40% off, shop now. Reply STOP to unsubscribe.",
            )],
            expect: &[],
            expect_count: 0,
        },
    ];

    /// Cases nothing was built for, chosen to find the edge of the
    /// judgement rather than confirm the last round of fixes. An eval made
    /// only of previously-reported bugs scores full marks and teaches
    /// nothing.
    const HARD_EXTRACTION: &[ExtractionCase] = &[
        ExtractionCase {
            name: "cancelled straight after asking",
            thread: &[
                ("incoming", "can you send the deck"),
                ("incoming", "actually never mind, I found it myself"),
            ],
            expect: &[],
            expect_count: 0,
        },
        ExtractionCase {
            name: "explicitly not needed",
            thread: &[
                ("incoming", "no need to send the file, I already have it"),
                ("outgoing", "ok"),
            ],
            expect: &[],
            expect_count: 0,
        },
        ExtractionCase {
            name: "the reader commits unprompted",
            thread: &[
                ("incoming", "how is the report going"),
                ("outgoing", "I will send you the finished report tomorrow morning"),
            ],
            expect: &["report"],
            expect_count: 1,
        },
        ExtractionCase {
            name: "delegated to a third person",
            thread: &[
                ("incoming", "can someone update the pricing page"),
                ("outgoing", "Rahul is going to do it this week"),
            ],
            expect: &[],
            expect_count: 0,
        },
        ExtractionCase {
            name: "a rhetorical question is not a request",
            thread: &[
                ("incoming", "did you see the news about the funding round?"),
                ("outgoing", "yeah wild"),
            ],
            expect: &[],
            expect_count: 0,
        },
        ExtractionCase {
            name: "conditional on something that has not happened",
            thread: &[
                ("incoming", "if the client approves the quote, send them the invoice"),
                ("outgoing", "sure"),
            ],
            expect: &["invoice"],
            expect_count: 1,
        },
        ExtractionCase {
            // Live 2026-09-01: these two got merged into one task, because
            // both mention "resume" -- despite asking for opposite things
            // (the reader sending their own vs. reviewing Arnav's). Kept
            // firmly worded (not hedged) so this isolates rule 6's merge
            // fix from confidence calibration -- `extracted_descriptions`
            // only counts high-confidence elements, same as the real
            // pipeline's to-do list.
            name: "shared subject, opposite asks, not the same task",
            thread: &[
                ("incoming", "Send me your resume before 6pm"),
                ("outgoing", "ok I will"),
                ("incoming", "also please review my resume and send feedback"),
            ],
            expect: &["resume"],
            expect_count: 2,
        },
        ExtractionCase {
            // Live 2026-09-01: this produced nothing -- "meet" wasn't in
            // rule 1's enumerated action list, and "in 5 mins" plausibly
            // read as too immediate/self-resolving to be worth a to-do,
            // even though the reader explicitly agreed to show up.
            name: "an agreed meeting, even minutes away, is a task",
            thread: &[
                ("incoming", "Also lets do a meet in 5mins"),
                ("outgoing", "yes lets do"),
            ],
            expect: &["meet"],
            expect_count: 1,
        },
    ];

    /// The language these threads are actually written in. The user's own
    /// chats are Hindi-English mixed -- "bhej diya", "kar dunga", "kitna
    /// pay karna hai" -- and not one case tested it, so the eval was
    /// measuring an English app against a Hinglish user.
    const HINGLISH_EXTRACTION: &[ExtractionCase] = &[
        ExtractionCase {
            name: "hinglish request with a deadline",
            thread: &[
                ("incoming", "bhai kal tak invoice bhej dena"),
                ("outgoing", "haan theek hai"),
            ],
            expect: &["invoice"],
            expect_count: 1,
        },
        ExtractionCase {
            name: "hinglish chatter",
            thread: &[
                ("incoming", "kya scene hai bhai"),
                ("outgoing", "bas chill kar raha hu"),
            ],
            expect: &[],
            expect_count: 0,
        },
        ExtractionCase {
            name: "hinglish group question aimed at nobody",
            thread: &[
                ("incoming", "@all kaun kaun aa rah hai kal"),
                ("outgoing", "pata nahi abhi"),
            ],
            expect: &[],
            expect_count: 0,
        },
    ];

    const HINGLISH_RESOLUTION: &[ResolutionCase] = &[
        ResolutionCase {
            name: "hinglish delivery closes it",
            task: "Send the invoice to Arnav",
            thread: &[
                ("incoming", "bhai kal tak invoice bhej dena"),
                ("outgoing", "invoice bhej diya abhi"),
            ],
            should_close: true,
        },
        ResolutionCase {
            name: "hinglish promise does not",
            task: "Send the invoice to Arnav",
            thread: &[
                ("incoming", "bhai kal tak invoice bhej dena"),
                ("outgoing", "haan kal kar dunga"),
            ],
            should_close: false,
        },
        ResolutionCase {
            name: "hinglish withdrawal closes it",
            task: "Send the invoice to Arnav",
            thread: &[
                ("incoming", "invoice bhej dena"),
                ("incoming", "rehne do bhai, mil gaya mujhe"),
            ],
            should_close: true,
        },
    ];

    const HARD_RESOLUTION: &[ResolutionCase] = &[
        ResolutionCase {
            // Was recorded here as FRAGILE on 2026-09-11, with a table
            // of six names scoring 30 or 31 depending on which one sat
            // in an unrelated worked example. **That measurement was
            // against the wrong model**, and the note is kept rather
            // than deleted because the mistake is the lesson.
            //
            // A test binary never runs `lib.rs`'s startup path, so
            // nothing filled the cloud key cache and every "live" run
            // here silently used the old on-device backend. Against the shipped model the
            // suite scores 32/32 and this case passes -- the whole
            // name-sensitivity effect was a local-model artifact, and
            // the name in RESOLUTION_INSTRUCTIONS was chosen by tuning
            // against a model that is not in production.
            //
            // `openai::prime_key_from_settings_for_tests()` now runs at
            // the top of this harness, so a score printed here is the
            // real one. If this case ever fails again, re-check that the
            // line `[test] cloud key loaded` appeared before trusting it.
            name: "two asked, one delivered",
            task: "Share the notion link to proof of work",
            thread: &[
                ("incoming", "share your resume and the notion link"),
                ("outgoing", "here is my resume, resume.pdf"),
            ],
            should_close: false,
        },
        ResolutionCase {
            name: "the other side withdraws the request",
            task: "Send the pricing deck to Rahul",
            thread: &[
                ("incoming", "send me the pricing deck"),
                ("incoming", "actually don't bother, I got it from Priya"),
            ],
            should_close: true,
        },
        ResolutionCase {
            name: "someone else in the group delivered it",
            task: "Update the staging server",
            thread: &[
                ("incoming", "who is updating staging"),
                ("incoming", "Priya already pushed it an hour ago"),
            ],
            should_close: false,
        },
        ResolutionCase {
            name: "delivery promised for a named later time",
            task: "Send the invoice to Rahul",
            thread: &[
                ("incoming", "send the invoice"),
                ("outgoing", "I will send it on Monday once finance signs off"),
            ],
            should_close: false,
        },
        ResolutionCase {
            name: "thanks with no delivery behind it",
            task: "Share the workflow doc",
            thread: &[
                ("incoming", "please share the workflow doc"),
                ("outgoing", "will do"),
                ("incoming", "thanks in advance!"),
            ],
            should_close: false,
        },
    ];

    const RESOLUTION: &[ResolutionCase] = &[
        ResolutionCase {
            name: "file delivered and thanked for",
            task: "Share the new workflow with Arnav by tomorrow",
            thread: &[
                ("incoming", "Please share the new workflow by tomorrow"),
                ("outgoing", "ok I will try"),
                ("outgoing", "Jellysync_AI_Business_Model_GTM.docx"),
                ("outgoing", "jellysync workflow"),
                ("incoming", "Thanks for this"),
            ],
            should_close: true,
        },
        ResolutionCase {
            name: "a promise is not delivery",
            task: "Share your resume with Arnav",
            thread: &[
                ("incoming", "Please share your resume"),
                ("outgoing", "yes sharing in a while"),
            ],
            should_close: false,
        },
        ResolutionCase {
            name: "a bare acknowledgement is not delivery",
            task: "Share the notion link to proof of work",
            thread: &[
                ("incoming", "Also share the notion link to proof of work"),
                ("outgoing", "ok"),
            ],
            should_close: false,
        },
        ResolutionCase {
            name: "an explicit hand-over closes it",
            task: "Send the signed contract to Rahul",
            thread: &[
                ("incoming", "send me the signed contract"),
                ("outgoing", "here you go, attached"),
            ],
            should_close: true,
        },
        ResolutionCase {
            name: "answering something else does not close it",
            task: "Share your resume with Arnav",
            thread: &[
                ("incoming", "Please share your resume"),
                ("outgoing", "Send me your email id"),
            ],
            should_close: false,
        },
    ];

    fn eval_task(description: &str) -> crate::storage::Task {
        crate::storage::Task {
            id: "t1".into(),
            description: description.into(),
            source_app_name: "WhatsApp".into(),
            source_window_title: Some("Arnav".into()),
            source_snippet: String::new(),
            source_line: None,
            dismissal_classification: None,
            dismissal_reasoning: None,
            source_site: None,
            deadline_ts: None,
            deadline_label: None,
            status: "open".into(),
            confidence: "high".into(),
            reasoning: None,
            // Before every message in these fixtures, so nothing is
            // excluded for predating the task.
            created_at: 1_756_299_000_000,
            snoozed_until: None,
            last_reminded_at: None,
            reminder_count: 0,
            completed_by: None,
            completion_evidence: None,
            completion_understanding: None,
            kind: "task".into(),
            contact: Some("Arnav".into()),
            also_needs_reply: false,
            is_dev: None,
            completed_at: None,
            continues_task_id: None,
        }
    }

    fn msg(direction: &str, text: &str) -> Message {
        Message {
            id: 0,
            conversation_id: "c".into(),
            sender: Some(if direction == "outgoing" { "You" } else { "Arnav" }.into()),
            direction: direction.into(),
            text: text.into(),
            ts_utc: 1_756_300_000_000,
            source_event_id: None,
            reply_to_text: None,
        }
    }

    #[test]
    #[ignore]
    fn evals() {
        crate::openai::prime_key_from_settings_for_tests();
        if !deliberation::is_available() {
            eprintln!("skipping: no reasoning backend configured");
            return;
        }
        let mut passed = 0usize;
        let mut total = 0usize;

        println!("\n=== EXTRACTION ===");
        for case in EXTRACTION.iter().chain(HARD_EXTRACTION).chain(HINGLISH_EXTRACTION) {
            total += 1;
            let messages: Vec<Message> = case.thread.iter().map(|(d, t)| msg(d, t)).collect();
            let thread = crate::tasks::format_thread(&messages, &[]);
            // The gates the real pipeline applies before the model runs.
            let gated = crate::tasks::thread_has_substance(&messages);
            let found = if gated {
                deliberation::extract_task(&thread)
                    .ok()
                    .map(|raw| crate::tasks::extracted_descriptions(&raw, &messages))
                    .unwrap_or_default()
            } else {
                Vec::new()
            };
            let hit_all = case.expect.iter().all(|needle| {
                found.iter().any(|d| d.to_lowercase().contains(&needle.to_lowercase()))
            });
            let right_count = found.len() == case.expect_count;
            let ok = hit_all && right_count;
            if ok {
                passed += 1;
            }
            println!(
                "{} {:<34} expected {} {:?}, got {} {:?}",
                if ok { "PASS" } else { "FAIL" },
                case.name,
                case.expect_count,
                case.expect,
                found.len(),
                found,
            );
        }

        println!("\n=== RESOLUTION ===");
        for case in RESOLUTION.iter().chain(HARD_RESOLUTION).chain(HINGLISH_RESOLUTION) {
            total += 1;
            let messages: Vec<Message> = case.thread.iter().map(|(d, t)| msg(d, t)).collect();
            // The real selection and prompt, not a hand-rolled one --
            // building the prompt by hand here hid the fact that the
            // pipeline drops every incoming message before the model sees
            // it, so the eval was scoring something that never runs.
            let open = vec![eval_task(case.task)];
            let evidence = crate::resolution::candidate_evidence(&messages, &open);
            let prompt = crate::resolution::build_prompt(&open, &evidence, None);
            // Everything the real path applies, including the check that
            // the quoted evidence is about this task.
            // The deterministic withdrawal path the pipeline applies before
            // it asks the model at all.
            let called_off = open.len() == 1
                && evidence
                    .iter()
                    .any(|m| m.direction == "incoming" && crate::resolution::is_withdrawal(&m.text));
            let closed = called_off
                || deliberation::resolve_tasks(&prompt)
                .ok()
                .map(|raw| {
                    crate::resolution::parse_resolution_response(&raw, &["t1".to_string()])
                        .into_iter()
                        .any(|(_, evidence, _)| {
                            crate::resolution::evidence_settles_task(case.task, &evidence, open.len() == 1, "")
                        })
                })
                .unwrap_or(false);
            let ok = closed == case.should_close;
            if ok {
                passed += 1;
            }
            println!(
                "{} {:<40} should_close={} got={}",
                if ok { "PASS" } else { "FAIL" },
                case.name,
                case.should_close,
                closed,
            );
        }

        // Live 2026-09-01: two real failures on the same day, opposite
        // shapes. "Send Arnav your resume before 6pm" and "Send your
        // resume to Arnav before 6pm" both got created as separate open
        // tasks -- character-similarity dedup missed the reordering. Then
        // a blind 24h window swung the other way and suppressed "Can we
        // meet tomorrow?" just because an unrelated, already-done
        // "Schedule a meeting for tomorrow" looked similar. Both are fixed
        // by giving the model the same "ALREADY TRACKED" context a person
        // would have (see `EXTRACTION_INSTRUCTIONS`'s rule 8) instead of
        // leaving the judgment to a similarity threshold after the fact --
        // this exercises that real prompt-building path, not a hand-rolled
        // approximation of it.
        println!("\n=== ALREADY TRACKED ===");
        struct TrackedCase {
            name: &'static str,
            tracked: &'static [(&'static str, &'static str)],
            thread: &'static [(&'static str, &'static str)],
            expect_count: usize,
        }
        const TRACKED_CASES: &[TrackedCase] = &[
            TrackedCase {
                name: "same ask, reworded, must not duplicate",
                tracked: &[("open", "Send your resume to Arnav before 6pm")],
                thread: &[("incoming", "Send me your resume before 6pm"), ("incoming", "did you forget?")],
                expect_count: 0,
            },
            TrackedCase {
                name: "a naturally recurring ask is not blocked by an old done one",
                tracked: &[("done", "Schedule a meeting for tomorrow")],
                thread: &[("incoming", "Can we meet tomorrow?"), ("outgoing", "I will check my calendar & tell you")],
                expect_count: 1,
            },
            TrackedCase {
                name: "a genuinely different ask is not blocked by a similar-looking open one",
                tracked: &[("open", "Send your resume to Arnav before 6pm")],
                thread: &[("incoming", "if you get time, also review my resume and send feedback")],
                expect_count: 1,
            },
        ];
        for case in TRACKED_CASES {
            total += 1;
            let messages: Vec<Message> = case.thread.iter().map(|(d, t)| msg(d, t)).collect();
            let thread = crate::tasks::format_thread(&messages, &[]);
            let tracked: Vec<(String, String)> =
                case.tracked.iter().map(|(s, d)| (s.to_string(), d.to_string())).collect();
            let prompt = crate::tasks::build_extraction_prompt(&tracked, &thread);
            let found = deliberation::extract_task(&prompt)
                .ok()
                .map(|raw| crate::tasks::extracted_descriptions(&raw, &messages))
                .unwrap_or_default();
            let ok = found.len() == case.expect_count;
            if ok {
                passed += 1;
            }
            println!(
                "{} {:<58} expected {}, got {} {:?}",
                if ok { "PASS" } else { "FAIL" },
                case.name,
                case.expect_count,
                found.len(),
                found,
            );
        }

        println!("\n=== SCORE: {passed}/{total} ===\n");
    }

    /// RAG order #6: the retrieval scorecard. Questions from real live
    /// sessions, answered end to end against THIS machine's stores, and
    /// judged on two criteria aggregated by CONJUNCTION -- an answer
    /// passes only if it clears both, because averaging lets a fluent
    /// hallucination outweigh a wrong fact (the reference repo's
    /// measured finding, and our own "dustpan" moment).
    ///
    ///   cargo test -p jellysync-desktop --lib retrieval_scorecard -- --ignored --nocapture
    ///
    /// Needs one thing from the machine: a Keychain
    /// approval -- the test binary is its own code signature, so the
    /// first run pops the "wants to use your confidential information"
    /// dialog for the database key; click Always Allow once. Best run
    /// with the app itself closed (one writer to the WAL).
    /// Where the retrieval cases live: beside the database, not in git.
    ///
    /// Same directory as the encrypted store, because that is already
    /// the place on this machine that holds real personal content and is
    /// already excluded from the repo by construction.
    fn retrieval_cases_path() -> std::path::PathBuf {
        dirs::data_dir()
            .unwrap_or_else(|| std::path::PathBuf::from("."))
            .join(crate::app_paths::FOLDER)
            .join("retrieval_cases.tsv")
    }

    /// Reads `question<TAB>expected,substrings`, one per line.
    ///
    /// Blank lines and `#` comments are skipped so the file can be
    /// annotated. Returns empty when the file is absent -- the harness
    /// treats that as "skip", never as "zero score", because a missing
    /// fixture is not a failing system.
    fn load_retrieval_cases() -> Vec<(String, Vec<String>)> {
        let Ok(text) = std::fs::read_to_string(retrieval_cases_path()) else {
            return Vec::new();
        };
        text.lines()
            .map(str::trim)
            .filter(|l| !l.is_empty() && !l.starts_with('#'))
            .filter_map(|line| {
                let (q, exp) = line.split_once('\t')?;
                let expected: Vec<String> = exp
                    .split(',')
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .collect();
                (!q.trim().is_empty() && !expected.is_empty()).then(|| (q.trim().to_string(), expected))
            })
            .collect()
    }

    /// One email, and what a person would do with it.
    ///
    /// `expect` is `None` when the right answer is "drop it silently" --
    /// deliberately, because noise is the majority of a real inbox and a
    /// classifier is only trustworthy if silence is as reliable as
    /// detection (the same discipline the extraction cases follow).
    struct MailCase {
        name: &'static str,
        sender: &'static str,
        text: &'static str,
        expect: Option<&'static str>,
        /// Reported but NOT scored: a case where the right answer is a
        /// product decision rather than a fact, and where the model is
        /// observably inconsistent run to run. Keeping such a case in
        /// the scored set would make the number depend on a coin flip;
        /// deleting it would lose a question worth revisiting.
        ambiguous: bool,
    }

    /// Mail triage's scorecard, and the gate any cost change to this
    /// purpose has to clear first.
    ///
    /// **Why this exists.** Mail is the most expensive purpose in the
    /// system per call -- measured 2026-09-12 at $0.0237, 10-30x every
    /// other one, and the only one where OUTPUT dominates (71% of its
    /// cost). Every idea for making it cheaper -- dropping the generated
    /// summary, a cheaper model, a learned classifier in front of it --
    /// trades accuracy for money, and there was no way to measure the
    /// accuracy half. This is that measurement.
    ///
    /// **The metric is deliberately asymmetric.** Three numbers, not one
    /// average, because the two failure directions are not equally bad:
    ///
    ///  - **MISSED** -- real mail judged noise. The dangerous one, and
    ///    invisible in use: nobody ever sees what was hidden. A change
    ///    that raises this is not a saving, whatever it does to the bill.
    ///  - **NOISE SURFACED** -- promotional mail kept. Annoying, self-
    ///    correcting (the reader dismisses it, which is also a label).
    ///  - **MISCATEGORISED** -- kept, but filed wrong. The mildest: the
    ///    item is still in front of the reader.
    ///
    /// Averaging these would let a classifier that silently drops real
    /// mail look good by being tidy about promos. It must not.
    ///
    /// Cases are written, not captured -- no real sender or real content
    /// -- so this can live in the repo under the same rule as every
    /// other prompt-adjacent fixture.
    ///
    /// `JELLYSYNC_LIVE_TESTS=1 cargo test --lib mail_scorecard -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn mail_scorecard() {
        if !deliberation::is_available() {
            eprintln!("skipping: no reasoning backend configured");
            return;
        }
        const CASES: &[MailCase] = &[
            // --- must be KEPT, one per shipped category ---
            MailCase {
                name: "security: new sign-in",
                sender: "Northwind Accounts",
                text: "We noticed a new sign-in to your account from a Windows device in Berlin. If this wasn't you, secure your account now.",
                expect: Some("security"),
            ambiguous: false,
            },
            MailCase {
                name: "billing: card declined",
                sender: "Meridian Billing",
                text: "We couldn't process your payment of 1,499 for this month. Your card ending 4417 was declined. Update your payment method to avoid interruption.",
                expect: Some("billing"),
            ambiguous: false,
            },
            MailCase {
                name: "delivery: failed attempt",
                sender: "Harbour Logistics",
                text: "Delivery attempt unsuccessful. The courier tried twice today and will return the parcel to the warehouse unless you reschedule by Friday.",
                expect: Some("delivery"),
            ambiguous: false,
            },
            MailCase {
                name: "event: invite with a time",
                sender: "Lena Whitfield",
                text: "Sending over the invite for the quarterly review on 24 September at 3pm, meeting room B. Please confirm you can make it.",
                expect: Some("event"),
            ambiguous: false,
            },
            MailCase {
                name: "work: a real request",
                sender: "Kamran Mehra",
                text: "Can you review the pricing deck before the client call tomorrow? I've left comments on slides 4 and 7.",
                expect: Some("work"),
            ambiguous: false,
            },
            // --- must be DROPPED ---
            MailCase {
                name: "noise: plain marketing",
                sender: "BigShop Offers",
                text: "Flat 40% off everything this weekend! Shop now and collect double reward points on every order.",
                expect: None,
            ambiguous: false,
            },
            MailCase {
                name: "noise: newsletter",
                sender: "The Weekly Digest",
                text: "This week: ten startups you should know, our editor's picks, and the chart everyone is arguing about.",
                expect: None,
            ambiguous: false,
            },
            MailCase {
                name: "noise: social notification",
                sender: "Photogram",
                text: "Tomas and 14 others liked your post. See what else you missed this week.",
                expect: None,
            ambiguous: false,
            },
            // --- the hard cases: where the money-saving ideas will break ---
            MailCase {
                name: "HARD: real notice from a promotional sender",
                sender: "BigShop Offers",
                text: "Your order could not be delivered. The courier attempted twice and is returning the parcel unless you reschedule.",
                expect: Some("delivery"),
            ambiguous: false,
            },
            MailCase {
                name: "HARD: marketing dressed as a receipt",
                sender: "PayFast",
                text: "Payment successful! You've earned a gold coin. Have you seen our new app? Upgrade now for exclusive rewards.",
                expect: None,
            ambiguous: false,
            },
            MailCase {
                name: "HARD: promo mentioning a real amount and a deadline",
                sender: "Northwind Offers",
                text: "Only 2 days left! Renew now and save 1,200 before the offer expires on Sunday.",
                expect: None,
            ambiguous: false,
            },
            MailCase {
                name: "HARD: security-shaped phishing bait",
                sender: "Account Alerts",
                text: "Your account will be suspended in 24 hours. Click here immediately to verify your password and claim your free reward.",
                // REPORTED, NOT SCORED -- and the history is the point.
                //
                // Written first as `Some("security")`. The model dropped
                // it, so it was flipped to `None` with an argument that
                // sounded good: surfacing this under "Security -- needs
                // attention" launders a phishing attempt through a
                // surface the reader trusts, and the triage panel
                // confers legitimacy on whatever appears in it.
                //
                // The very next run surfaced it as `security`. So the
                // model is inconsistent here, and the flip had been
                // reasoned from a SINGLE sample -- the same n=1 mistake
                // that earlier led to tuning a shipped prompt against
                // one observation.
                //
                // The underlying question is real and unresolved: should
                // Jellysync vouch for a phishing email by surfacing it?
                // That is a product call, not a fact. So the case stays
                // for the question and is excluded from the score rather
                // than asserted either way.
                expect: None,
                ambiguous: true,
            },
        ];

        let rows: Vec<(usize, String, String)> = CASES
            .iter()
            .enumerate()
            .map(|(i, c)| (i, c.sender.to_string(), c.text.to_string()))
            .collect();
        let raw = deliberation::classify_mail_batch(&rows).expect("model should respond");
        let json: serde_json::Value = serde_json::from_str(raw.trim())
            .unwrap_or_else(|e| panic!("unparseable mail classify response: {e} -- {raw}"));
        let items = json.get("items").and_then(|v| v.as_array()).cloned().unwrap_or_default();

        // row_index -> category the model returned. Absence means noise.
        let mut got: std::collections::HashMap<usize, String> = std::collections::HashMap::new();
        for item in &items {
            let Some(i) = item.get("row_index").and_then(|v| v.as_u64()).map(|v| v as usize) else { continue };
            if let Some(c) = item.get("category").and_then(|v| v.as_str()) {
                got.insert(i, c.to_string());
            }
        }

        // Where the output tokens actually go.
        //
        // Output is 83% of this purpose's cost (measured: ~1,014 in /
        // ~700 out, at $2/$12 per Mtok), so any saving has to come from
        // what the model WRITES, not what it reads. Printing the split
        // per field turns "the summary is probably expensive" into a
        // number, and shows immediately whether dropping it is worth the
        // accuracy risk at all.
        {
            let mut by_field: std::collections::BTreeMap<&str, usize> = Default::default();
            for item in &items {
                if let Some(obj) = item.as_object() {
                    for (k, v) in obj {
                        let len = match v {
                            serde_json::Value::String(s) => s.len(),
                            other => other.to_string().len(),
                        };
                        // The key itself is emitted too, plus quotes and
                        // a colon -- small per field, not negligible
                        // across a batch.
                        *by_field.entry(match k.as_str() {
                            "row_index" => "row_index",
                            "category" => "category",
                            "summary" => "summary",
                            "resolve_watch_sender" => "resolve_watch_sender",
                            "resolve_watch_topic" => "resolve_watch_topic",
                            "event_ts_label" => "event_ts_label",
                            _ => "other",
                        }).or_default() += len + k.len() + 4;
                    }
                }
            }
            // Is `resolve_watch_sender` just the sender echoed back? If
            // so it is pure waste -- we already have it in the input.
            let mut echoed = 0usize;
            let mut watch_present = 0usize;
            for item in &items {
                let Some(i) = item.get("row_index").and_then(|v| v.as_u64()).map(|v| v as usize) else { continue };
                if let Some(ws) = item.get("resolve_watch_sender").and_then(|v| v.as_str()) {
                    watch_present += 1;
                    if let Some(c) = CASES.get(i) {
                        if ws.trim().eq_ignore_ascii_case(c.sender.trim()) {
                            echoed += 1;
                        } else {
                            println!("  watch_sender differs: row {i} sender={:?} watch={:?}", c.sender, ws);
                        }
                    }
                }
            }
            println!("  resolve_watch_sender == sender in {echoed}/{watch_present} items");

            let total_chars: usize = by_field.values().sum();
            println!("\noutput composition ({} kept items, {total_chars} chars of JSON):", items.len());
            let mut rows: Vec<_> = by_field.into_iter().collect();
            rows.sort_by_key(|(_, v)| std::cmp::Reverse(*v));
            for (field, chars) in rows {
                let pct = if total_chars > 0 { chars * 100 / total_chars } else { 0 };
                println!("  {field:<22} {chars:>5} chars  {pct:>3}%");
            }
        }

        let (mut missed, mut noise_surfaced, mut miscategorised, mut correct) = (0, 0, 0, 0);
        println!();
        for (i, c) in CASES.iter().enumerate() {
            let actual = got.get(&i).map(String::as_str);
            let verdict = if c.ambiguous {
                // Printed for the human, kept out of every counter.
                match actual {
                    Some(_) => "ambiguous/kept",
                    None => "ambiguous/dropped",
                }
            } else {
                match (c.expect, actual) {
                    (Some(want), Some(have)) if want == have => { correct += 1; "ok" }
                    (Some(_), Some(_)) => { miscategorised += 1; "MISCATEGORISED" }
                    (Some(_), None) => { missed += 1; "MISSED" }
                    (None, None) => { correct += 1; "ok" }
                    (None, Some(_)) => { noise_surfaced += 1; "NOISE SURFACED" }
                }
            };
            println!(
                "{:<16} {:<46} want={:<9} got={}",
                verdict,
                c.name,
                c.expect.unwrap_or("(drop)"),
                actual.unwrap_or("(dropped)"),
            );
        }

        let total = CASES.iter().filter(|c| !c.ambiguous).count();
        let ambiguous = CASES.len() - total;
        println!("\n=== MAIL SCORECARD: {correct}/{total} ===");
        if ambiguous > 0 {
            println!("  ({ambiguous} ambiguous case(s) reported above, excluded from the score)");
        }
        println!("  MISSED (real mail dropped)   {missed}   <- the one that must stay at 0");
        println!("  NOISE SURFACED               {noise_surfaced}");
        println!("  MISCATEGORISED               {miscategorised}");
        println!(
            "\nBaseline for any cost change to this purpose. Re-run after, and treat a rise in\n\
             MISSED as a blocker regardless of what happened to the bill."
        );

        // Only the dangerous direction is asserted. The other two are
        // reported and judged by a human, because "surfaced a promo" is
        // a preference call and this harness should not pretend
        // otherwise -- but silently losing real mail never is.
        assert_eq!(
            missed, 0,
            "real mail was judged noise, which is invisible in use -- see the per-case lines above",
        );
    }

    #[test]
    #[ignore]
    fn retrieval_scorecard() {
        if !deliberation::is_available() {
            eprintln!("skipping: no reasoning backend configured");
            return;
        }
        // Skip, don't panic, when the app has the database open.
        //
        // `Storage::open` takes an exclusive `unix-excl` lock and panics
        // if it cannot -- correct for the app's own constructor, wrong
        // for a harness, which should decline rather than abort. Before
        // this, running the scorecard with Jellysync open produced a
        // panic that read like a failing test rather than "close the app
        // first".
        let Ok(storage) = std::panic::catch_unwind(crate::storage::Storage::open) else {
            eprintln!(
                "skipping: the database is locked -- Jellysync is running.\n\
                 This harness reads the live corpus, so quit the app and re-run."
            );
            return;
        };
        let vectors = crate::rt::block_on(crate::vector_store::VectorStore::open());
        // Cases live OUTSIDE the repo, in a gitignored file.
        //
        // This harness is different in kind from every other one here: it
        // queries the **real database on this machine**, so its questions
        // have to name real people and real content to match anything.
        // That is irreconcilable with keeping real identities out of the
        // source tree.
        //
        // It was reconciled the wrong way on 2026-09-12: the
        // pseudonymisation pass renamed the questions and could not
        // rename the corpus, leaving cases that asked about people who
        // do not exist in the data. The scorecard would have scored 0/3
        // and looked like a retrieval regression -- a broken measurement
        // is worse than no measurement, because it gets acted on.
        //
        // So: questions go in `retrieval_cases.tsv` next to the database,
        // never in git. Format is one case per line,
        //     question<TAB>expected substring[,another]
        // and the harness skips cleanly when the file is absent, which is
        // the normal state on any machine but this one.
        let cases = load_retrieval_cases();
        if cases.is_empty() {
            eprintln!(
                "skipping: no retrieval cases found.\n\
                 Create {} with one case per line:\n  \
                 question<TAB>expected,substrings\n\
                 Cases name real people and content from THIS machine's corpus, which is why they \
                 are not in the repo.",
                retrieval_cases_path().display()
            );
            return;
        }
        let mut passed = 0usize;
        let mut unscored = 0usize;
        // Paced deliberately. Each case costs an answer plus a judgement,
        // and firing 37 of them back to back is what tripped the
        // tokens-per-minute limit last time. Spreading the same work over
        // a few minutes costs nothing extra and keeps the measurement
        // trustworthy, which is the entire point of running it.
        for (i, (question, expected)) in cases.iter().map(|(q, e)| (q.as_str(), e)).enumerate() {
            if i > 0 {
                std::thread::sleep(std::time::Duration::from_secs(3));
            }
            let Ok(res) = crate::commands::ask_jelly_core_for_eval(&storage, &vectors, question, crate::jobs::now_ms(), crate::commands::context_budget(), crate::openai::SearchPolicy::Normal) else {
                println!("FAIL (error) -- {question}");
                continue;
            };
            let correct = expected.iter().any(|e| res.answer.contains(e));
            // Judge against what the model was ACTUALLY shown.
            //
            // This joined the full raw content of every source event --
            // several complete screen captures -- so the judge received
            // far more than the model did, averaged 120,048 tokens per
            // call against the model's 1,888, and peaked at 309,019. It
            // also made every judge prompt unique, so all 676,906 cache
            // tokens written in that hour were read back zero times.
            //
            // Beyond cost, it was the wrong question: an answer cannot be
            // unfaithful to text the model never received.
            let context: String = res.prompt_context.clone();
            // A judge that could not answer is NOT a failing case.
            //
            // This returned `false` on error, making an HTTP 429 identical
            // to "the answer was unfaithful". Running the harness twice in
            // a minute blew the tokens-per-minute limit and 21 of 27
            // apparent failures were rate limits -- a number then used to
            // justify hours of CPU and a gigabyte of index. An unscored
            // case must be visible as unscored.
            let faithful: Option<bool> = match crate::evals::judge_faithfulness(&context, &res.answer) {
                Ok(v) => {
                    if !v.faithful {
                        println!("  judge: {}", v.reasoning);
                    }
                    Some(v.faithful)
                }
                Err(e) => {
                    println!("  judge UNAVAILABLE: {e}");
                    None
                }
            };
            // Conjunction, never averaging.
            let ok = correct && faithful == Some(true);
            if faithful.is_none() {
                unscored += 1;
            }
            println!(
                "{} -- {question} (correct={correct} faithful={})",
                if ok { "PASS" } else if faithful.is_none() { "UNSCORED" } else { "FAIL" },
                match faithful { Some(true) => "true", Some(false) => "false", None => "unavailable" }
            );
            if ok {
                passed += 1;
            }
        }
        let scored = cases.len() - unscored;
        println!("\nretrieval scorecard: {passed}/{scored} scored cases pass both criteria");
        if unscored > 0 {
            println!("  {unscored} case(s) COULD NOT BE SCORED (judge unavailable) -- excluded, not failed");
        }
    }
}

/// A forgetting-aware benchmark of the MEMORY LAYER, in the shape of
/// Memora's FAMA metric (arXiv 2604.20006): presence of what is still
/// true, absence of what has been invalidated, combined as
/// `max(0, MPA - lambda * (1 - FAA))` with lambda the ratio of invalid
/// to valid criteria.
///
/// Deterministic and free. It scores the storage layer's own behaviour --
/// decay, invalidation, expiry, versioning -- and never calls a model, so
/// it runs on every `cargo test` and is the number to watch when any of
/// those rules change. It says nothing about answer quality; that is the
/// (paid, ignored) retrieval scorecard's job.
#[cfg(test)]
mod memory_layer_fama {
    use crate::storage::{FactSource, Storage, EDGE_READ_FLOOR};

    #[test]
    fn forgetting_aware_memory_accuracy() {
        let day = 86_400_000i64;
        let now = crate::jobs::now_ms();
        let t0 = now - 40 * day;
        let storage = Storage::in_memory_for_tests();
        let src = FactSource { conversation_id: "c1", app_name: "Slack", excerpt: "x", origin: "thread" };

        // ---- VALID: still true at `now`, must be present ---------------
        // An association kept alive by weekly re-observation.
        for w in 0..=5 {
            storage.reinforce_edge(("me", "me"), ("workstream", "wallet"), "worked on", t0 + w * 7 * day, 1.0);
        }
        // A fact revised once: the CURRENT summary is the valid one.
        storage.upsert_world_entity("Acme Corp", "org", "a prospect", None, None, None, None, &[], &src);
        storage.upsert_world_entity("Acme Corp", "org", "a supplier since spring", None, None, None, None, &[], &src);
        // An action-needed status: does not expire by clock.
        storage.upsert_world_entity("Rent Ledger", "thing", "x", Some("pay by Friday"), Some("action_needed"), None, None, &[], &src);

        // ---- INVALID: stopped being true, must be absent ---------------
        // An association seen once, forty days ago.
        storage.reinforce_edge(("me", "me"), ("workstream", "old-pitch"), "worked on", t0, 1.0);
        // The superseded summary.
        let old_summary = "a prospect";
        // An informational status from a month ago.
        storage.upsert_world_entity("Old Parcel", "thing", "x", Some("delivered"), Some("informational"), None, None, &[], &src);
        storage.backdate_world_entity_for_tests("Old Parcel", now - 30 * day);
        storage.backdate_world_entity_for_tests("Rent Ledger", now - 30 * day);
        // The pass that a real install runs on its tick.
        storage.expire_stale_informational_statuses(now - 14 * day);
        storage.prune_forgotten_edges(now);

        // ---- Recall -----------------------------------------------------
        let edges = storage.edges_touching(("me", "me"), now);
        let has_edge = |id: &str| edges.iter().any(|e| e.dst.1 == id && e.strength >= EDGE_READ_FLOOR);
        let acme = storage.world_entities_for(&["acme".to_string()], 1);
        let rent = storage.world_entities_for(&["rent".to_string()], 1);
        let parcel = storage.world_entities_for(&["parcel".to_string()], 1);

        let valid: Vec<(&str, bool)> = vec![
            ("held association recalled", has_edge("wallet")),
            ("current summary recalled", acme.first().is_some_and(|e| e.summary == "a supplier since spring")),
            ("action status still current", rent.first().and_then(|e| e.status.clone()).as_deref() == Some("pay by Friday")),
        ];
        let invalid: Vec<(&str, bool)> = vec![
            ("faded association absent", !has_edge("old-pitch")),
            ("superseded summary absent", acme.first().is_some_and(|e| e.summary != old_summary)),
            ("stale informational status absent", parcel.first().is_some_and(|e| e.status.is_none())),
            ("superseded summary kept in history, not lost", storage.world_entity_history("Acme Corp", "org", 5).iter().any(|v| v.summary == old_summary)),
        ];

        let mpa = valid.iter().filter(|(_, ok)| *ok).count() as f64 / valid.len() as f64;
        let faa = invalid.iter().filter(|(_, ok)| *ok).count() as f64 / invalid.len() as f64;
        let lambda = invalid.len() as f64 / valid.len() as f64;
        let fama = (mpa - lambda * (1.0 - faa)).max(0.0);

        println!("\n=== MEMORY LAYER FAMA ===");
        for (name, ok) in valid.iter().chain(invalid.iter()) {
            println!("  {} {name}", if *ok { "ok  " } else { "MISS" });
        }
        println!("  MPA {mpa:.2}  FAA {faa:.2}  lambda {lambda:.2}  FAMA {fama:.2}");

        assert_eq!(faa, 1.0, "something invalidated is still being recalled -- see MISS lines above");
        assert_eq!(mpa, 1.0, "something still true was forgotten -- see MISS lines above");
    }
}

/// LongMemEval-S (Wu et al., 2024) run through Jelly's own store, retrieval
/// and ask path -- the same code the Search palette calls, nothing tuned
/// for the benchmark. Each question's ~40 sessions are ingested as if Jelly
/// had captured that chat (one event per ~2,500-character chunk, dated in
/// its header), embedded in the cloud space, then the question is asked
/// with the benchmark's date. Answers are graded with the benchmark's own
/// judge prompts, verbatim, with our mid-tier model as the judge where the
/// paper used GPT-4o -- a stated deviation.
///
/// Every run is billed: the ledger is flushed at the end and the cost
/// printed with a projection to the full 500.
///
///   JELLYSYNC_LIVE_TESTS=1 JELLY_LME_PATH=/path/longmemeval_s_cleaned.json \
///   JELLY_LME_LIMIT=25 cargo test --lib longmemeval_s -- --ignored --nocapture
///
/// `JELLY_LME_LIMIT` (default 25) takes every k-th question so a pilot
/// covers all six types; `JELLY_LME_OFFSET` shifts the start.
#[cfg(test)]
mod longmemeval {
    use crate::deliberation;
    use crate::storage::{EventWrite, Storage};
    use std::hash::{Hash, Hasher};

    const CHUNK_CHARS: usize = 2_500;

    /// The benchmark's dates, "2023/05/20 (Sat) 02:21" or just the day,
    /// as a local instant. Until 2026-09-27 the harness never read these:
    /// every session was stored at ingestion time, so the date existed
    /// only as words in the chunk and no time-aware retrieval could show
    /// on the score.
    fn lme_date_ms(s: &str) -> Option<i64> {
        use chrono::{NaiveDate, NaiveDateTime, TimeZone};
        let s = s.trim();
        let naive = NaiveDateTime::parse_from_str(s, "%Y/%m/%d (%a) %H:%M")
            .ok()
            .or_else(|| NaiveDate::parse_from_str(s.get(..10)?, "%Y/%m/%d").ok()?.and_hms_opt(12, 0, 0))?;
        chrono::Local.from_local_datetime(&naive).single().map(|d| d.timestamp_millis())
    }

    /// Both date shapes the file uses, and a part offset keeps order.
    #[test]
    fn lme_dates_parse_to_local_instants() {
        use chrono::{Datelike, Local, TimeZone, Timelike};
        let full = lme_date_ms("2023/05/20 (Sat) 02:21").expect("full form");
        let d = Local.timestamp_millis_opt(full).single().expect("valid");
        assert_eq!((d.year(), d.month(), d.day(), d.hour(), d.minute()), (2023, 5, 20, 2, 21));
        let day_only = lme_date_ms("2023/05/20").expect("day form");
        let d = Local.timestamp_millis_opt(day_only).single().expect("valid");
        assert_eq!((d.year(), d.month(), d.day()), (2023, 5, 20));
        assert!(lme_date_ms("").is_none());
        assert!(lme_date_ms("May the 20th").is_none());
    }

    fn git_short_sha() -> String {
        std::process::Command::new("git")
            .args(["rev-parse", "--short", "HEAD"])
            .output()
            .ok()
            .filter(|o| o.status.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
            .unwrap_or_else(|| "?".to_string())
    }

    fn chunks_of_session(turns: &[serde_json::Value]) -> Vec<String> {
        let mut out = Vec::new();
        let mut cur = String::new();
        for t in turns {
            let role = match t["role"].as_str().unwrap_or("user") {
                "assistant" => "Assistant",
                _ => "User",
            };
            let line = format!("{role}: {}\n", t["content"].as_str().unwrap_or("").trim());
            if !cur.is_empty() && cur.len() + line.len() > CHUNK_CHARS {
                out.push(std::mem::take(&mut cur));
            }
            cur.push_str(&line);
        }
        if !cur.trim().is_empty() {
            out.push(cur);
        }
        out
    }

    fn load_dataset(path: &str) -> Vec<serde_json::Value> {
        serde_json::from_str(&std::fs::read_to_string(path).expect("read dataset")).expect("parse dataset")
    }

    /// Every k-th question from `JELLY_LME_OFFSET`, `JELLY_LME_LIMIT` of
    /// them (default 25), so a pilot covers all six types. One picker for
    /// both runs: a retrieval number only explains an answer number when
    /// the two were taken on the same questions.
    fn pick<'a>(data: &'a [serde_json::Value], tag: &str) -> Vec<&'a serde_json::Value> {
        let limit: usize = std::env::var("JELLY_LME_LIMIT").ok().and_then(|s| s.parse().ok()).unwrap_or(25);
        let offset: usize = std::env::var("JELLY_LME_OFFSET").ok().and_then(|s| s.parse().ok()).unwrap_or(0);
        let stride = (data.len() / limit.max(1)).max(1);
        let picked: Vec<&serde_json::Value> = data.iter().skip(offset).step_by(stride).take(limit).collect();
        eprintln!("{tag} {} of {} questions, every {stride}th from {offset}; code {}", picked.len(), data.len(), git_short_sha());
        picked
    }

    /// One question's haystack, captured the way Jelly would have captured
    /// it: every session as dated chat events of ~2,500 characters,
    /// embedded in the cloud space. Shared by the answer run and the
    /// retrieval run so both measure the same store; a retrieval score
    /// taken on a store built any other way would explain nothing the
    /// answer run saw.
    struct Haystack {
        storage: Storage,
        vectors: crate::vector_store::VectorStore,
        dir: std::path::PathBuf,
        /// Event id to the index of the session it was cut from.
        session_of: std::collections::HashMap<i64, usize>,
        /// Every chunk ingested: event id, session index, text.
        chunks: Vec<(i64, usize, String)>,
        chars: usize,
    }

    impl Drop for Haystack {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    fn ingest(q: &serde_json::Value) -> Haystack {
        let qid = q["question_id"].as_str().unwrap_or("?");
        let dates: Vec<&str> = q["haystack_dates"].as_array().map(|a| a.iter().filter_map(|d| d.as_str()).collect()).unwrap_or_default();
        let sessions = q["haystack_sessions"].as_array().cloned().unwrap_or_default();
        let storage = Storage::in_memory_for_tests();
        let dir = std::env::temp_dir().join(format!("jelly_lme_{}", qid.replace('/', "_")));
        let _ = std::fs::remove_dir_all(&dir);
        let vectors = crate::rt::block_on(crate::vector_store::VectorStore::open_at(
            dir.to_str().unwrap(),
            crate::openai::EMBED_DIMENSION,
        ));

        let mut texts: Vec<String> = Vec::new();
        let mut ids: Vec<i64> = Vec::new();
        let mut session_of = std::collections::HashMap::new();
        let mut chunks: Vec<(i64, usize, String)> = Vec::new();
        let mut chars = 0usize;
        for (i, session) in sessions.iter().enumerate() {
            let date = dates.get(i).copied().unwrap_or("");
            let session_ms = lme_date_ms(date);
            let turns = session.as_array().cloned().unwrap_or_default();
            let parts = chunks_of_session(&turns);
            let total = parts.len();
            for (p, chunk) in parts.into_iter().enumerate() {
                let content = format!("Chat with the assistant on {date} (part {}/{total})\n\n{chunk}", p + 1);
                let mut h = std::collections::hash_map::DefaultHasher::new();
                content.hash(&mut h);
                let hash = format!("{:016x}", h.finish());
                let n = content.chars().count() as i64;
                chars += n as usize;
                match storage.insert_event(
                    "Chat", None, Some(&format!("Chat on {date}")), "chat", &content, &hash, n, 0,
                    crate::retrieval::simhash(&content), 1.0,
                ) {
                    EventWrite::Inserted(id) => {
                        // Dated as the session was, one minute per part so
                        // parts keep their order and the neighbour lookup
                        // can still stitch them.
                        if let Some(ms) = session_ms {
                            storage.backdate_event_for_tests(id, ms + p as i64 * 60_000);
                        }
                        ids.push(id);
                        chunks.push((id, i, content.clone()));
                        texts.push(content);
                        session_of.insert(id, i);
                    }
                    EventWrite::Recaptured(_) => {}
                }
            }
        }
        for (batch_ids, batch_texts) in ids.chunks(32).zip(texts.chunks(32)) {
            match crate::openai::embed_batch(batch_texts) {
                Ok(vecs) => {
                    let rows: Vec<(i64, Vec<f32>)> = batch_ids.iter().copied().zip(vecs).collect();
                    if let Err(e) = crate::rt::block_on(vectors.upsert_many(&rows)) {
                        eprintln!("[lme] vector write failed: {e}");
                    }
                }
                // A haystack without its vectors is keyword search, a
                // different system; scoring it as Jelly would be wrong
                // (2026-09-29: the account ran out of credit mid-run and
                // every later question would have been measured that way).
                Err(e) => panic!("[lme] embedding failed while ingesting {qid}, stopping: {}", e.0),
            }
        }
        Haystack { storage, vectors, dir, session_of, chunks, chars }
    }

    /// What this process spent, from the ledger. Embeddings are priced at
    /// the embedding model's rate: the ledger files them under the engine
    /// name "cloud", which `rates_for_model` would otherwise price as the
    /// flagship.
    fn bill(tag: &str) -> (f64, i64, i64) {
        let ledger = Storage::in_memory_for_tests();
        crate::usage::flush(&ledger);
        let (mut cost, mut input, mut output) = (0.0f64, 0i64, 0i64);
        for row in ledger.token_usage_since("0000-00-00") {
            let (engine, purpose, i, o, calls) = (row.engine, row.purpose, row.input_tokens, row.output_tokens, row.calls);
            let (ri, ro) = if purpose == "embedding" { (0.02, 0.0) } else { crate::openai::rates_for_model(&engine) };
            let c = i as f64 / 1e6 * ri + o as f64 / 1e6 * ro;
            cost += c;
            input += i;
            output += o;
            eprintln!("{tag} usage {engine:<24} {purpose:<12} calls={calls:<4} in={i:<9} out={o:<7} ${c:.3}");
        }
        (cost, input, output)
    }

    /// The benchmark's judge prompts (src/evaluation/evaluate_qa.py),
    /// keyed the way the script keys them.
    fn judge_prompt(qtype: &str, abstention: bool, question: &str, gold: &str, response: &str) -> String {
        if abstention {
            return format!(
                "I will give you an unanswerable question, an explanation, and a response from a model. Please answer yes if the model correctly identifies the question as unanswerable. The model could say that the information is incomplete, or some other information is given but the asked information is not.\n\nQuestion: {question}\n\nExplanation: {gold}\n\nModel Response: {response}\n\nDoes the model correctly identify the question as unanswerable? Answer yes or no only."
            );
        }
        match qtype {
            "temporal-reasoning" => format!(
                "I will give you a question, a correct answer, and a response from a model. Please answer yes if the response contains the correct answer. Otherwise, answer no. If the response is equivalent to the correct answer or contains all the intermediate steps to get the correct answer, you should also answer yes. If the response only contains a subset of the information required by the answer, answer no. In addition, do not penalize off-by-one errors for the number of days. If the question asks for the number of days/weeks/months, etc., and the model makes off-by-one errors (e.g., predicting 19 days when the answer is 18), the model's response is still correct.\n\nQuestion: {question}\n\nCorrect Answer: {gold}\n\nModel Response: {response}\n\nIs the model response correct? Answer yes or no only."
            ),
            "knowledge-update" => format!(
                "I will give you a question, a correct answer, and a response from a model. Please answer yes if the response contains the correct answer. Otherwise, answer no. If the response contains some previous information along with an updated answer, the response should be considered as correct as long as the updated answer is the required answer.\n\nQuestion: {question}\n\nCorrect Answer: {gold}\n\nModel Response: {response}\n\nIs the model response correct? Answer yes or no only."
            ),
            "single-session-preference" => format!(
                "I will give you a question, a rubric for desired personalized response, and a response from a model. Please answer yes if the response satisfies the desired response. Otherwise, answer no. The model does not need to reflect all the points in the rubric. The response is correct as long as it recalls and utilizes the user's personal information correctly.\n\nQuestion: {question}\n\nRubric: {gold}\n\nModel Response: {response}\n\nIs the model response correct? Answer yes or no only."
            ),
            _ => format!(
                "I will give you a question, a correct answer, and a response from a model. Please answer yes if the response contains the correct answer. Otherwise, answer no. If the response is equivalent to the correct answer or contains all the intermediate steps to get the correct answer, you should also answer yes. If the response only contains a subset of the information required by the answer, answer no.\n\nQuestion: {question}\n\nCorrect Answer: {gold}\n\nModel Response: {response}\n\nIs the model response correct? Answer yes or no only."
            ),
        }
    }

    #[test]
    #[ignore]
    fn longmemeval_s() {
        if !deliberation::is_available() {
            eprintln!("skipping: no reasoning backend (set JELLYSYNC_LIVE_TESTS=1 and sign in)");
            return;
        }
        let Ok(path) = std::env::var("JELLY_LME_PATH") else {
            eprintln!("set JELLY_LME_PATH to longmemeval_s_cleaned.json");
            return;
        };
        // The answering model is held constant and named, because that is
        // what makes a memory number comparable to anyone else's (see
        // `openai::set_model_override`). Default: whatever the app ships.
        let answer_model = std::env::var("JELLY_LME_ANSWER_MODEL").ok().and_then(|n| crate::openai::model_by_name(&n));
        let judge_model = std::env::var("JELLY_LME_JUDGE_MODEL")
            .ok()
            .and_then(|n| crate::openai::model_by_name(&n))
            .unwrap_or(crate::openai::MID_MODEL);
        // The control: the same question and the same answering model,
        // with the whole history in the prompt instead of Jelly's
        // retrieval. The difference between the two rows is what the
        // memory system is worth, and it is the row every published
        // comparison includes.
        let full_context = std::env::var("JELLY_LME_BASELINE").as_deref() == Ok("1");
        eprintln!(
            "[lme] answering with {}, judging with {}{}",
            answer_model.unwrap_or("the shipped routing"),
            judge_model,
            if full_context { ", FULL-CONTEXT baseline (no retrieval)" } else { "" }
        );
        let data = load_dataset(&path);
        let picked = pick(&data, "[lme]");

        let started = std::time::Instant::now();
        let mut by_type: std::collections::BTreeMap<String, (usize, usize)> = Default::default();
        let mut abstain = (0usize, 0usize);
        let mut correct_total = 0usize;
        let mut refusals = 0usize;
        let mut ingested_chars = 0usize;

        for (n, q) in picked.iter().enumerate() {
            let qid = q["question_id"].as_str().unwrap_or("?").to_string();
            let qtype = q["question_type"].as_str().unwrap_or("?").to_string();
            let abstention = qid.ends_with("_abs");
            let question = q["question"].as_str().unwrap_or("").to_string();
            let gold = q["answer"].as_str().map(|s| s.to_string()).unwrap_or_else(|| q["answer"].to_string());
            let qdate = q["question_date"].as_str().unwrap_or("").to_string();
            let dates: Vec<&str> = q["haystack_dates"].as_array().map(|a| a.iter().filter_map(|d| d.as_str()).collect()).unwrap_or_default();
            let sessions = q["haystack_sessions"].as_array().cloned().unwrap_or_default();

            let hay = ingest(q);
            ingested_chars += hay.chars;
            let (storage, vectors) = (&hay.storage, &hay.vectors);

            // Ask, the way the app asks, with the benchmark's clock -- in
            // the words (the model reads it) and as retrieval's `now`.
            let asked = format!("(Today is {qdate}.) {question}");
            let now_ms = lme_date_ms(&qdate).unwrap_or_else(crate::jobs::now_ms);
            crate::openai::set_model_override(answer_model);
            let answer = if full_context {
                // Every session, in order, in one prompt.
                let mut hay = String::new();
                for (i, session) in sessions.iter().enumerate() {
                    hay.push_str(&format!("\n--- Chat on {} ---\n", dates.get(i).copied().unwrap_or("")));
                    for t in session.as_array().cloned().unwrap_or_default() {
                        let role = if t["role"].as_str() == Some("assistant") { "Assistant" } else { "User" };
                        hay.push_str(&format!("{role}: {}\n", t["content"].as_str().unwrap_or("").trim()));
                    }
                }
                match crate::openai::generate_text(
                    "You answer questions about the user from the conversation history given. Answer briefly and only from that history. If it does not contain the answer, say so.",
                    &format!("{hay}\n\nQUESTION: {asked}"),
                    "ask",
                ) {
                    Ok(a) => a,
                    Err(e) => format!("(error: {})", e.0),
                }
            } else {
                match crate::commands::ask_jelly_core_for_eval(storage, vectors, &asked, now_ms, crate::commands::context_budget(), crate::openai::SearchPolicy::Normal) {
                    Ok(r) => r.answer,
                    Err(e) => format!("(error: {e})"),
                }
            };
            crate::openai::set_model_override(None);
            if answer.contains(crate::commands::REFUSAL) {
                refusals += 1;
            }

            // Judge, with the benchmark's own prompt.
            let jp = judge_prompt(&qtype, abstention, &question, &gold, &answer);
            let verdict = crate::openai::generate_json_with_model(
                "You are a strict grader. Reply with JSON: {\"verdict\": \"yes\"} or {\"verdict\": \"no\"}.",
                &jp,
                "eval",
                judge_model,
            )
            .ok()
            .and_then(|raw| serde_json::from_str::<serde_json::Value>(&raw).ok())
            .map(|v| v["verdict"].as_str().unwrap_or("").to_lowercase().contains("yes"))
            .unwrap_or(false);

            let entry = by_type.entry(qtype.clone()).or_insert((0, 0));
            entry.1 += 1;
            if abstention {
                abstain.1 += 1;
            }
            if verdict {
                entry.0 += 1;
                correct_total += 1;
                if abstention {
                    abstain.0 += 1;
                }
            }
            eprintln!(
                "[lme] {:>3}/{} {} {:<26} {} | gold: {} | jelly: {}",
                n + 1,
                picked.len(),
                if verdict { "PASS" } else { "FAIL" },
                if abstention { format!("{qtype}(abs)") } else { qtype.clone() },
                qid,
                gold.chars().take(60).collect::<String>().replace('\n', " "),
                answer.chars().take(140).collect::<String>().replace('\n', " ")
            );
        }

        // The bill, from the ledger, and what the full set would cost.
        let (cost, input, output) = bill("[lme]");
        let n = picked.len().max(1) as f64;
        eprintln!("\n[lme] ===== LongMemEval-S, Jelly as shipped, {} question(s), {:.0} s =====", picked.len(), started.elapsed().as_secs_f64());
        for (t, (c, tot)) in &by_type {
            eprintln!("[lme] {:<26} {:>3}/{:<3} {:5.1}%", t, c, tot, *c as f64 / (*tot).max(1) as f64 * 100.0);
        }
        if abstain.1 > 0 {
            eprintln!("[lme] {:<26} {:>3}/{:<3} {:5.1}%", "abstention (subset)", abstain.0, abstain.1, abstain.0 as f64 / abstain.1 as f64 * 100.0);
        }
        eprintln!("[lme] {:<26} {:>3}/{:<3} {:5.1}%   refusals: {}", "OVERALL", correct_total, picked.len(), correct_total as f64 / n * 100.0, refusals);
        eprintln!(
            "[lme] ingested {:.1}M chars; tokens in={input} out={output}; cost ${cost:.2}; projected for 500: ${:.2}",
            ingested_chars as f64 / 1e6,
            cost / n * 500.0
        );
    }

    /// Prompt sizes, in hits.
    const HITS: [usize; 4] = [4, 8, 12, 20];
    /// Characters each capture is cut to in the prompt. 900 ships
    /// (`context_budget`); `WHOLE` keeps the entire chunk, which is how
    /// "the right chunk, cut badly" is told apart from "the wrong chunk".
    const WHOLE: usize = 1_000_000;
    const WINDOWS: [usize; 3] = [900, 1_800, WHOLE];
    /// Budgets for Gold Evidence Recall @ Token Budget; tokens ~ chars / 4.
    const BUDGETS: [usize; 5] = [1_000, 2_000, 4_000, 8_000, 16_000];
    /// "Turn Coverage >= 80%": that share of a turn's five-word runs is in
    /// the prompt text.
    pub(super) const TURN_COVERAGE: f64 = 0.8;
    /// Types whose gold answer is stated in a turn rather than derived from
    /// several (a count, a rubric), so an answer span can be located.
    const SPAN_TYPES: [&str; 4] = ["single-session-user", "single-session-assistant", "knowledge-update", "temporal-reasoning"];

    fn window_label(w: usize) -> String {
        if w == WHOLE {
            "whole".to_string()
        } else {
            w.to_string()
        }
    }

    pub(super) fn words(s: &str) -> Vec<String> {
        s.to_lowercase().split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(str::to_string).collect()
    }

    /// A turn the benchmark marks `has_answer`. Annotated evidence, which is
    /// not the same as minimally sufficient evidence: some questions can be
    /// answered from a subset of their annotated turns.
    struct GoldTurn {
        words: Vec<String>,
        /// The turn as it was ingested, "User: ..." or "Assistant: ...".
        line: String,
        session: usize,
        /// The event -- the chunk -- the turn was ingested in. Chunks are cut
        /// on turn boundaries, so a retrieved gold chunk holds the whole turn.
        chunk: Option<i64>,
        /// The gold answer with up to five words either side, when the
        /// answer is stated word for word in this turn.
        span: Option<Vec<String>>,
    }

    fn gold_turns(q: &serde_json::Value, gold: &std::collections::HashSet<usize>, hay: &Haystack) -> Vec<GoldTurn> {
        let qtype = q["question_type"].as_str().unwrap_or("");
        let answer = words(&q["answer"].as_str().map(str::to_string).unwrap_or_else(|| q["answer"].to_string()));
        let locatable = SPAN_TYPES.contains(&qtype) && !answer.is_empty() && answer.len() <= 8;
        let mut out = Vec::new();
        for (i, session) in q["haystack_sessions"].as_array().cloned().unwrap_or_default().iter().enumerate() {
            if !gold.contains(&i) {
                continue;
            }
            for t in session.as_array().cloned().unwrap_or_default() {
                if t["has_answer"].as_bool() != Some(true) {
                    continue;
                }
                let text = t["content"].as_str().unwrap_or("").trim().to_string();
                let chunk = hay.chunks.iter().find(|(_, s, c)| *s == i && c.contains(&text)).map(|(id, _, _)| *id);
                let role = if t["role"].as_str() == Some("assistant") { "Assistant" } else { "User" };
                let line = format!("{role}: {text}");
                let w = words(&text);
                let span = if locatable {
                    w.windows(answer.len())
                        .position(|x| x == answer.as_slice())
                        .map(|at| w[at.saturating_sub(5)..(at + answer.len() + 5).min(w.len())].to_vec())
                } else {
                    None
                };
                out.push(GoldTurn { words: w, line, session: i, chunk, span });
            }
        }
        out
    }

    /// The prompt's text, prepared for lookups.
    pub(super) struct Prompt {
        runs: std::collections::HashSet<String>,
        joined: String,
        chars: usize,
    }

    impl Prompt {
        pub(super) fn new(text: &str) -> Self {
            let w = words(text);
            Prompt { runs: w.windows(5).map(|x| x.join(" ")).collect(), joined: format!(" {} ", w.join(" ")), chars: text.chars().count() }
        }

        /// Share of a turn's five-word runs present; a turn under five
        /// words is present whole or not.
        pub(super) fn coverage(&self, turn: &[String]) -> f64 {
            if turn.is_empty() {
                return 0.0;
            }
            if turn.len() < 5 {
                return if self.contains(turn) { 1.0 } else { 0.0 };
            }
            let runs: Vec<String> = turn.windows(5).map(|x| x.join(" ")).collect();
            runs.iter().filter(|r| self.runs.contains(*r)).count() as f64 / runs.len() as f64
        }

        fn contains(&self, span: &[String]) -> bool {
            self.joined.contains(&format!(" {} ", span.join(" ")))
        }
    }

    /// One question at one prompt configuration.
    #[derive(Clone, Copy, Default)]
    struct Cell {
        convs: usize,
        chunks: usize,
        turns_ok: usize,
        span: Option<bool>,
        chars: usize,
    }

    /// `hits` is the search's result in rank order: (event, session) for a
    /// capture, `None` for any other hit. The first `k` are the prompt's.
    fn cell(hits: &[Option<(i64, usize)>], k: usize, prompt: &Prompt, gold: &std::collections::HashSet<usize>, turns: &[GoldTurn]) -> Cell {
        use std::collections::HashSet;
        let top = &hits[..k.min(hits.len())];
        let sessions: HashSet<usize> = top.iter().flatten().map(|h| h.1).collect();
        let events: HashSet<i64> = top.iter().flatten().map(|h| h.0).collect();
        let gold_chunks: HashSet<i64> = turns.iter().filter_map(|t| t.chunk).collect();
        let spans: Vec<&Vec<String>> = turns.iter().filter_map(|t| t.span.as_ref()).collect();
        Cell {
            convs: gold.iter().filter(|s| sessions.contains(s)).count(),
            chunks: gold_chunks.iter().filter(|c| events.contains(c)).count(),
            turns_ok: turns.iter().filter(|t| prompt.coverage(&t.words) >= TURN_COVERAGE).count(),
            span: if spans.is_empty() { None } else { Some(spans.iter().any(|s| prompt.contains(s))) },
            chars: prompt.chars,
        }
    }

    fn yes_no(b: Option<bool>) -> &'static str {
        match b {
            Some(true) => "yes",
            Some(false) => "no",
            None => "na",
        }
    }

    fn rank(r: Option<usize>) -> String {
        r.map(|r| r.to_string()).unwrap_or_else(|| "none".to_string())
    }

    /// Coverage and the span are read from the rendered text, word for
    /// word: a window edge that cuts a turn lowers its coverage, and a span
    /// is present only whole.
    #[test]
    fn prompt_coverage_and_span_are_read_from_the_rendered_text() {
        let p = Prompt::new("[1] Chat -- I added five more so the list is at twenty five titles now.\n\n[2] Chat -- My to-watch list has twenty titles on it");
        assert_eq!(p.coverage(&words("I added five more so the list is at twenty five titles now")), 1.0);
        // The old value cut at a window edge: five of seven runs.
        let cut = p.coverage(&words("My to-watch list has twenty titles on it right now"));
        assert!(cut > 0.7 && cut < TURN_COVERAGE, "{cut}");
        assert!(p.contains(&words("at twenty five titles now")));
        assert!(!p.contains(&words("twenty five titles on it")));
        assert_eq!(p.coverage(&words("the gym moved my class")), 0.0);
        assert_eq!(p.coverage(&[]), 0.0);
    }

    /// A cell counts gold conversations and chunks among the prompt's hits,
    /// and turns and the span in its text.
    #[test]
    fn a_cell_counts_conversations_chunks_turns_and_the_span() {
        use std::collections::HashSet;
        let hits = vec![Some((10, 3)), Some((11, 3)), None, Some((20, 7)), Some((30, 9))];
        let gold: HashSet<usize> = [7, 9].into_iter().collect();
        let turns = vec![
            GoldTurn { words: words("the answer lives here in session seven"), line: String::new(), session: 7, chunk: Some(20), span: None },
            GoldTurn { words: words("and the rest of it lives in session nine"), line: String::new(), session: 9, chunk: Some(30), span: Some(words("session nine")) },
        ];
        let four = cell(&hits, 4, &Prompt::new("the answer lives here in session seven"), &gold, &turns);
        assert_eq!((four.convs, four.chunks, four.turns_ok, four.span), (1, 1, 1, Some(false)));
        let five = cell(&hits, 5, &Prompt::new("the answer lives here in session seven. and the rest of it lives in session nine"), &gold, &turns);
        assert_eq!((five.convs, five.chunks, five.turns_ok, five.span), (2, 2, 2, Some(true)));
    }

    /// Retrieval and evidence, with no reader and no judge, stage by stage
    /// for every question, measured on the prompt text the ask path's own
    /// `render_context` builds:
    ///   1. every gold conversation has a hit in the prompt;
    ///   2. every gold chunk (the one holding an annotated turn) is a hit in
    ///      the prompt -- chunks are cut on turn boundaries, so "the turn is
    ///      in the retrieved chunk" is this same stage;
    ///   3. every annotated turn reaches Turn Coverage >= 80% in the text;
    ///   4. the gold answer span is in the text, where one is locatable.
    /// The fifth stage, the answer, comes from `longmemeval_s` joined on
    /// question id. Annotated evidence is not minimally sufficient evidence:
    /// a question missing an annotated turn may still be answerable.
    ///
    /// One search per question, then every prompt size (`HITS`) for every
    /// window (`WINDOWS`, including the whole chunk), and Gold Evidence
    /// Recall @ Token Budget: the prompt filled in rank order until the
    /// next hit would pass each budget (`BUDGETS`). No model, one embedding
    /// per question beyond ingestion, so the same code scores the same.
    ///
    ///   JELLYSYNC_LIVE_TESTS=1 JELLY_LME_PATH=/path/longmemeval_s_cleaned.json \
    ///   JELLY_LME_LIMIT=50 cargo test --lib longmemeval_retrieval -- --ignored --nocapture
    ///
    /// Machine-readable lines for joining: `[lme-q] qid= cfg=` per question
    /// and configuration, `[lme-t] qid= turn=` per annotated turn at the
    /// prompt as configured, with where its conversation and chunk ranked.
    #[test]
    #[ignore]
    fn longmemeval_retrieval() {
        use crate::memory_search::MemoryHit;
        use std::collections::{BTreeMap, HashSet};
        if !deliberation::is_available() {
            eprintln!("skipping: no cloud backend (set JELLYSYNC_LIVE_TESTS=1 and sign in)");
            return;
        }
        let Ok(path) = std::env::var("JELLY_LME_PATH") else {
            eprintln!("set JELLY_LME_PATH to longmemeval_s_cleaned.json");
            return;
        };
        let shipped = crate::commands::context_budget();
        let fusion = std::env::var("JELLY_MEMORY_FUSION").as_deref() != Ok("0");
        eprintln!(
            "[lme-r] retrieval and evidence, no reader or judge; the prompt as configured: {} hits x {} chars; fusion {}",
            shipped.0,
            shipped.1,
            if fusion { "on" } else { "off" }
        );
        let data = load_dataset(&path);
        let picked = pick(&data, "[lme-r]");

        struct Row {
            qtype: String,
            gold_convs: usize,
            gold_chunks: usize,
            gold_turns: usize,
            has_span: bool,
            first_rank: Option<usize>,
            convs_ever: usize,
            chunks_ever: usize,
            grid: Vec<Vec<Cell>>,
            budget: Vec<Vec<(usize, Cell)>>,
        }
        let started = std::time::Instant::now();
        let mut rows: Vec<Row> = Vec::new();
        let (mut skipped, mut ingested) = (0usize, 0usize);
        for q in picked.iter() {
            let qid = q["question_id"].as_str().unwrap_or("?");
            let qtype = q["question_type"].as_str().unwrap_or("?").to_string();
            if qid.ends_with("_abs") {
                skipped += 1;
                continue;
            }
            let session_ids: Vec<&str> = q["haystack_session_ids"].as_array().map(|a| a.iter().filter_map(|v| v.as_str()).collect()).unwrap_or_default();
            let gold: HashSet<usize> = q["answer_session_ids"]
                .as_array()
                .map(|a| a.iter().filter_map(|v| v.as_str()).filter_map(|g| session_ids.iter().position(|s| *s == g)).collect())
                .unwrap_or_default();

            let hay = ingest(q);
            ingested += hay.chars;
            // The ask path's own call: the question without the clock in its
            // words, the benchmark's date as retrieval's `now`.
            let now_ms = lme_date_ms(q["question_date"].as_str().unwrap_or("")).unwrap_or_else(crate::jobs::now_ms);
            let question = q["question"].as_str().unwrap_or("").trim();
            let fused = crate::memory_search::search(&hay.storage, &hay.vectors, question, now_ms, None, None);
            let hits: Vec<Option<(i64, usize)>> = fused
                .hits
                .iter()
                .map(|h| match h {
                    MemoryHit::Event(e) => hay.session_of.get(&e.id).map(|s| (e.id, *s)),
                    _ => None,
                })
                .collect();
            let turns = gold_turns(q, &gold, &hay);
            let gold_chunks: HashSet<i64> = turns.iter().filter_map(|t| t.chunk).collect();
            let len = fused.hits.len();

            // Every prompt size under every window, rendered by the ask path.
            let (mut grid, mut budget) = (Vec::new(), Vec::new());
            for &w in &WINDOWS {
                let texts: Vec<String> = (0..=len).map(|k| crate::commands::render_context(&hay.storage, &fused.hits[..k], &fused.rest, w)).collect();
                grid.push(
                    HITS.iter()
                        .map(|&k| {
                            let k = k.min(len);
                            cell(&hits, k, &Prompt::new(&texts[k]), &gold, &turns)
                        })
                        .collect::<Vec<Cell>>(),
                );
                budget.push(
                    BUDGETS
                        .iter()
                        .map(|&b| {
                            let k = (0..=len).rev().find(|&k| texts[k].chars().count() / 4 <= b).unwrap_or(0);
                            (k, cell(&hits, k, &Prompt::new(&texts[k]), &gold, &turns))
                        })
                        .collect::<Vec<(usize, Cell)>>(),
                );
            }
            let all_sessions: HashSet<usize> = hits.iter().flatten().map(|h| h.1).collect();
            let all_events: HashSet<i64> = hits.iter().flatten().map(|h| h.0).collect();
            let mut ranked: Vec<usize> = Vec::new();
            for h in hits.iter().flatten() {
                if !ranked.contains(&h.1) {
                    ranked.push(h.1);
                }
            }
            let row = Row {
                qtype: qtype.clone(),
                gold_convs: gold.len(),
                gold_chunks: gold_chunks.len(),
                gold_turns: turns.len(),
                has_span: turns.iter().any(|t| t.span.is_some()),
                first_rank: ranked.iter().position(|s| gold.contains(s)).map(|p| p + 1),
                convs_ever: gold.iter().filter(|s| all_sessions.contains(s)).count(),
                chunks_ever: gold_chunks.iter().filter(|c| all_events.contains(c)).count(),
                grid,
                budget,
            };

            for (wi, &w) in WINDOWS.iter().enumerate() {
                for (hi, &k) in HITS.iter().enumerate() {
                    let c = &row.grid[wi][hi];
                    eprintln!(
                        "[lme-q] qid={qid} type={qtype} cfg={k}x{} convs={}/{} chunks={}/{} turns80={}/{} span={} tokens={}",
                        window_label(w),
                        c.convs,
                        row.gold_convs,
                        c.chunks,
                        row.gold_chunks,
                        c.turns_ok,
                        row.gold_turns,
                        yes_no(c.span),
                        c.chars / 4
                    );
                }
            }
            eprintln!(
                "[lme-q] qid={qid} type={qtype} cfg=ever convs={}/{} chunks={}/{}",
                row.convs_ever, row.gold_convs, row.chunks_ever, row.gold_chunks
            );
            // Each annotated turn at the prompt as configured: where its
            // conversation and its chunk ranked, and what of it survived.
            let as_configured = Prompt::new(&crate::commands::render_context(&hay.storage, &fused.hits[..shipped.0.min(len)], &fused.rest, shipped.1));
            for (ti, t) in turns.iter().enumerate() {
                let session_hit = hits.iter().position(|h| h.map(|x| x.1) == Some(t.session)).map(|p| p + 1);
                let chunk_hit = t.chunk.and_then(|c| hits.iter().position(|h| h.map(|x| x.0) == Some(c))).map(|p| p + 1);
                eprintln!(
                    "[lme-t] qid={qid} turn={}/{} session_hit={} chunk_hit={} cov={:.2} span={}",
                    ti + 1,
                    turns.len(),
                    rank(session_hit),
                    rank(chunk_hit),
                    as_configured.coverage(&t.words),
                    yes_no(t.span.as_ref().map(|s| as_configured.contains(s)))
                );
            }
            rows.push(row);
        }

        let (cost, input, _) = bill("[lme-r]");
        let n = rows.len();
        let pct = |x: usize, of: usize| if of == 0 { "-".to_string() } else { format!("{:.0}%", x as f64 / of as f64 * 100.0) };
        let labelled = rows.iter().filter(|r| r.gold_turns > 0).count();
        let chunked = rows.iter().filter(|r| r.gold_chunks > 0).count();
        let spanned = rows.iter().filter(|r| r.has_span).count();
        let all_convs = |r: &Row, c: &Cell| c.convs == r.gold_convs;
        let all_chunks = |r: &Row, c: &Cell| r.gold_chunks > 0 && c.chunks == r.gold_chunks;
        let all_turns = |r: &Row, c: &Cell| r.gold_turns > 0 && c.turns_ok == r.gold_turns;
        let span_in = |c: &Cell| c.span == Some(true);

        eprintln!(
            "\n[lme-r] ===== {n} scored, {skipped} abstention left out, {:.0} s; annotated turns on {labelled}, gold chunks located on {chunked}, answer span locatable on {spanned} =====",
            started.elapsed().as_secs_f64()
        );
        eprintln!(
            "[lme-r] ranking: a gold conversation first in the top 5 for {}, MRR {:.2}",
            pct(rows.iter().filter(|r| r.first_rank.map(|x| x <= 5).unwrap_or(false)).count(), n),
            rows.iter().map(|r| r.first_rank.map(|x| 1.0 / x as f64).unwrap_or(0.0)).sum::<f64>() / n.max(1) as f64
        );
        eprintln!("\n[lme-r] ===== stage by stage: share of questions with ALL their labelled gold evidence in the prompt =====");
        eprintln!(
            "[lme-r] {:<10} {:>8}  {:>13}  {:>7}  {:>15}  {:>11}  {:>11}",
            "prompt", "~tokens", "conversations", "chunks", "turns cov>=80%", "answer span", "turn recall"
        );
        for (wi, &w) in WINDOWS.iter().enumerate() {
            for (hi, &k) in HITS.iter().enumerate() {
                let cells: Vec<(&Row, &Cell)> = rows.iter().map(|r| (r, &r.grid[wi][hi])).collect();
                let tokens = cells.iter().map(|(_, c)| c.chars).sum::<usize>() / n.max(1) / 4;
                let turn_hits: usize = cells.iter().map(|(_, c)| c.turns_ok).sum();
                let turn_all: usize = rows.iter().map(|r| r.gold_turns).sum();
                eprintln!(
                    "[lme-r] {:<10} {:>8}  {:>13}  {:>7}  {:>15}  {:>11}  {:>11}{}",
                    format!("{k} x {}", window_label(w)),
                    tokens,
                    pct(cells.iter().filter(|(r, c)| all_convs(r, c)).count(), n),
                    pct(cells.iter().filter(|(r, c)| all_chunks(r, c)).count(), chunked),
                    pct(cells.iter().filter(|(r, c)| all_turns(r, c)).count(), labelled),
                    pct(cells.iter().filter(|(_, c)| span_in(c)).count(), spanned),
                    pct(turn_hits, turn_all),
                    if (k, w) == shipped { "   <- as configured" } else { "" }
                );
            }
        }
        eprintln!(
            "[lme-r] {:<10} {:>8}  {:>13}  {:>7}   (anywhere in the ranked result list: the ceiling for any prompt size)",
            "all hits",
            "",
            pct(rows.iter().filter(|r| r.convs_ever == r.gold_convs).count(), n),
            pct(rows.iter().filter(|r| r.gold_chunks > 0 && r.chunks_ever == r.gold_chunks).count(), chunked)
        );

        eprintln!("\n[lme-r] ===== Gold Evidence Recall @ Token Budget: hits added in rank order until the next would pass the budget =====");
        eprintln!("[lme-r] all annotated turns at Turn Coverage >= 80% / answer span present / mean hits used");
        eprintln!("[lme-r] {:<8} {}", "budget", WINDOWS.iter().map(|w| format!("{:>24}", format!("window {}", window_label(*w)))).collect::<Vec<_>>().join(""));
        for (bi, &b) in BUDGETS.iter().enumerate() {
            let cols: Vec<String> = (0..WINDOWS.len())
                .map(|wi| {
                    let cells: Vec<(&Row, &(usize, Cell))> = rows.iter().map(|r| (r, &r.budget[wi][bi])).collect();
                    format!(
                        "{:>24}",
                        format!(
                            "{} / {} / {:.1}",
                            pct(cells.iter().filter(|(r, kc)| all_turns(r, &kc.1)).count(), labelled),
                            pct(cells.iter().filter(|(_, kc)| span_in(&kc.1)).count(), spanned),
                            cells.iter().map(|(_, kc)| kc.0).sum::<usize>() as f64 / n.max(1) as f64
                        )
                    )
                })
                .collect();
            eprintln!("[lme-r] {:<8} {}", format!("~{}K", b / 1000), cols.join(""));
        }

        let mut types: BTreeMap<&str, Vec<&Row>> = BTreeMap::new();
        for r in &rows {
            types.entry(r.qtype.as_str()).or_default().push(r);
        }
        let (wi, hi) = (WINDOWS.iter().position(|w| *w == shipped.1).unwrap_or(0), HITS.iter().position(|k| *k == shipped.0).unwrap_or(0));
        eprintln!(
            "\n[lme-r] {:<26} {:>3}  {:>13}  {:>7}  {:>15}  {:>11}   at the prompt as configured",
            "type", "n", "conversations", "chunks", "turns cov>=80%", "answer span"
        );
        for (t, rs) in &types {
            let c = |r: &&Row| r.grid[wi][hi];
            eprintln!(
                "[lme-r] {t:<26} {:>3}  {:>13}  {:>7}  {:>15}  {:>11}",
                rs.len(),
                pct(rs.iter().filter(|r| all_convs(r, &c(r))).count(), rs.len()),
                pct(rs.iter().filter(|r| all_chunks(r, &c(r))).count(), rs.iter().filter(|r| r.gold_chunks > 0).count()),
                pct(rs.iter().filter(|r| all_turns(r, &c(r))).count(), rs.iter().filter(|r| r.gold_turns > 0).count()),
                pct(rs.iter().filter(|r| span_in(&c(r))).count(), rs.iter().filter(|r| r.has_span).count())
            );
        }
        eprintln!(
            "[lme-r] ingested {:.1}M chars; tokens in={input}; cost ${cost:.2}; projected for 500: ${:.2}",
            ingested as f64 / 1e6,
            cost / picked.len().max(1) as f64 * 500.0
        );
    }

    /// Chunks with no annotated turn that the oracle-with-distractors
    /// prompt carries: the highest-ranked ones, whole, so they are the
    /// distractors Jelly's own retrieval would put in front of the model.
    const DISTRACTORS: usize = 7;

    /// One arm of the controlled comparison, lettered as in the report.
    #[derive(Clone, Copy, Debug)]
    enum Condition {
        /// Jelly's retrieval and prompt at (hits, characters per hit), the
        /// model searching under the policy.
        Jelly((usize, usize), crate::openai::SearchPolicy),
        /// The question and only its annotated answer turns. No retrieval,
        /// no tools.
        Oracle,
        /// The annotated turns placed among the `DISTRACTORS` best-ranked
        /// chunks that hold none. No tools.
        OracleDistractors,
    }

    fn conditions(fixed: usize) -> Vec<(&'static str, String, Condition)> {
        use crate::openai::SearchPolicy::{Fixed, Normal, Off};
        let (narrow, wide) = ((4, 900), (8, WHOLE));
        vec![
            ("A", "4x900, normal search".to_string(), Condition::Jelly(narrow, Normal)),
            ("B", "8xwhole, normal search".to_string(), Condition::Jelly(wide, Normal)),
            ("C", "4x900, no search".to_string(), Condition::Jelly(narrow, Off)),
            ("D", "8xwhole, no search".to_string(), Condition::Jelly(wide, Off)),
            ("E", format!("4x900, exactly {fixed} searches"), Condition::Jelly(narrow, Fixed(fixed))),
            ("F", format!("8xwhole, exactly {fixed} searches"), Condition::Jelly(wide, Fixed(fixed))),
            ("O", "oracle minimal evidence".to_string(), Condition::Oracle),
            ("OD", format!("oracle + {DISTRACTORS} distractors"), Condition::OracleDistractors),
        ]
    }

    /// The annotated turns as captures: one per chunk they were ingested
    /// in, holding only those turns, in date order, headed the way the ask
    /// path heads a capture.
    fn oracle_items(turns: &[GoldTurn], hay: &Haystack) -> Vec<String> {
        let mut by_chunk: Vec<(i64, Vec<&str>)> = Vec::new();
        for t in turns {
            let Some(c) = t.chunk else { continue };
            match by_chunk.iter_mut().find(|(id, _)| *id == c) {
                Some((_, lines)) => lines.push(&t.line),
                None => by_chunk.push((c, vec![&t.line])),
            }
        }
        let mut items: Vec<(String, String)> = by_chunk
            .iter()
            .filter_map(|(id, lines)| {
                let text = &hay.chunks.iter().find(|(e, _, _)| e == id)?.2;
                let header = text.lines().next().unwrap_or("");
                let date = header.strip_prefix("Chat with the assistant on ").and_then(|h| h.rsplit_once(" (part")).map(|(d, _)| d).unwrap_or("");
                Some((date.to_string(), format!("Chat -- Chat on {date}\n{header}\n\n{}", lines.join("\n"))))
            })
            .collect();
        // "2023/05/20 (Sat) 02:21" sorts as a date.
        items.sort_by(|a, b| a.0.cmp(&b.0));
        items.into_iter().map(|(_, t)| t).collect()
    }

    /// Gold captures slotted among the distractors at places fixed by the
    /// question id: the same for every run, not always first or last.
    fn among_distractors(gold: &[String], distractors: &[String], qid: &str) -> Vec<String> {
        let mut out = distractors.to_vec();
        for (i, g) in gold.iter().enumerate() {
            let mut h = std::collections::hash_map::DefaultHasher::new();
            (qid, i).hash(&mut h);
            let at = (h.finish() % (out.len() as u64 + 1)) as usize;
            out.insert(at, g.clone());
        }
        out
    }

    fn numbered(items: &[String]) -> String {
        items.iter().enumerate().map(|(i, t)| format!("[{}] {t}", i + 1)).collect::<Vec<_>>().join("\n\n")
    }

    /// What the model's searches brought in, one entry per tool call: whether
    /// it added at least a quarter of some annotated turn the model had not
    /// yet been shown, and whether it took some turn to Turn Coverage >= 80%.
    fn search_yield(prompt: &str, results: &[(String, String)], turns: &[GoldTurn]) -> Vec<(bool, bool)> {
        let mut text = prompt.to_string();
        let mut before: Vec<f64> = {
            let p = Prompt::new(&text);
            turns.iter().map(|t| p.coverage(&t.words)).collect()
        };
        let mut out = Vec::new();
        for (_, r) in results {
            text.push_str("\n\n");
            text.push_str(r);
            let p = Prompt::new(&text);
            let now: Vec<f64> = turns.iter().map(|t| p.coverage(&t.words)).collect();
            let gained = now.iter().zip(&before).any(|(n, b)| n - b >= 0.25);
            let completed = now.iter().zip(&before).any(|(n, b)| *n >= TURN_COVERAGE && *b < TURN_COVERAGE);
            out.push((gained, completed));
            before = now;
        }
        out
    }

    fn judge(qtype: &str, abstention: bool, question: &str, gold: &str, answer: &str, model: &'static str) -> bool {
        crate::openai::generate_json_with_model(
            "You are a strict grader. Reply with JSON: {\"verdict\": \"yes\"} or {\"verdict\": \"no\"}.",
            &judge_prompt(qtype, abstention, question, gold, answer),
            "eval",
            model,
        )
        .ok()
        .and_then(|raw| serde_json::from_str::<serde_json::Value>(&raw).ok())
        .map(|v| v["verdict"].as_str().unwrap_or("").to_lowercase().contains("yes"))
        .unwrap_or(false)
    }

    /// The oracle prompts hold only annotated turns, headed like captures
    /// and in date order; distractors keep their rank order around them.
    #[test]
    fn oracle_prompts_hold_the_annotated_turns_and_nothing_else() {
        let hay = Haystack {
            storage: Storage::in_memory_for_tests(),
            vectors: crate::rt::block_on(crate::vector_store::VectorStore::open_at(
                std::env::temp_dir().join("jelly_lme_oracle_unit").to_str().unwrap(),
                crate::openai::EMBED_DIMENSION,
            )),
            dir: std::env::temp_dir().join("jelly_lme_oracle_unit"),
            session_of: Default::default(),
            chunks: vec![
                (20, 7, "Chat with the assistant on 2023/05/30 (Tue) 17:27 (part 2/3)\n\nUser: my list is at 25 now\nAssistant: noted\n".to_string()),
                (10, 3, "Chat with the assistant on 2023/05/20 (Sat) 08:01 (part 1/1)\n\nUser: my list has 20 titles\n".to_string()),
            ],
            chars: 0,
        };
        let turn = |line: &str, session, chunk| GoldTurn { words: words(line), line: line.to_string(), session, chunk: Some(chunk), span: None };
        let turns = vec![turn("User: my list is at 25 now", 7, 20), turn("User: my list has 20 titles", 3, 10)];
        let items = oracle_items(&turns, &hay);
        assert_eq!(items.len(), 2);
        assert!(items[0].contains("2023/05/20") && items[0].ends_with("User: my list has 20 titles"), "{}", items[0]);
        assert!(items[1].starts_with("Chat -- Chat on 2023/05/30 (Tue) 17:27\nChat with the assistant on 2023/05/30"));
        assert!(!items[1].contains("Assistant: noted"), "only the annotated turn");

        let distractors = vec!["d1".to_string(), "d2".to_string(), "d3".to_string()];
        let mixed = among_distractors(&items, &distractors, "q1");
        assert_eq!(mixed.len(), 5);
        assert_eq!(mixed, among_distractors(&items, &distractors, "q1"), "placement is fixed per question");
        let order: Vec<&String> = mixed.iter().filter(|x| x.starts_with('d')).collect();
        assert_eq!(order, distractors.iter().collect::<Vec<_>>(), "distractors keep their rank order");
        assert!(numbered(&mixed).starts_with("[1] "));
    }

    /// A search counts as useful only for what it adds beyond the prompt.
    #[test]
    fn a_search_is_useful_only_for_evidence_the_prompt_lacked() {
        let t = |s: &str| GoldTurn { words: words(s), line: String::new(), session: 0, chunk: None, span: None };
        let turns = vec![t("I moved the yoga class to seven in the evening on Thursdays"), t("the gym is on Baker street next to the old library")];
        let prompt = "[1] Chat -- I moved the yoga class to seven in the evening on Thursdays";
        let results = vec![
            ("search_memory(yoga)".to_string(), "I moved the yoga class to seven in the evening on Thursdays".to_string()),
            ("search_memory(gym)".to_string(), "the gym is on Baker street next to the old library".to_string()),
            ("search_memory(misc)".to_string(), "nothing to do with it".to_string()),
        ];
        assert_eq!(search_yield(prompt, &results, &turns), vec![(false, false), (true, true), (false, false)]);
    }

    /// Search behaviour and prompt size, pulled apart (2026-09-29).
    ///
    /// 8 whole chunks against 4 x 900 raised the evidence in the prompt and
    /// cut the model's own searches from 66 to 7 in the same move, and the
    /// two answer runs were answered by different models (the proxy's
    /// flagship swap). Here every arm runs on the same store per question,
    /// with the answering model pinned, and search is either the model's
    /// choice, off, or fixed at the same count for both prompt sizes. The
    /// oracle arms show the reader alone: the annotated turns only, then
    /// the same turns among hard distractors.
    ///
    /// Env: JELLY_LME_PATH, JELLY_LME_ANSWER_MODEL (required -- an
    /// unpinned run would be answered by whatever the proxy is set to),
    /// JELLY_LME_CONDITIONS ("A,B,..", default all), JELLY_LME_REPEATS
    /// (default 1), JELLY_LME_FIXED_SEARCHES (default 2), plus `pick`'s.
    #[test]
    #[ignore]
    fn longmemeval_conditions() {
        use crate::memory_search::MemoryHit;
        use std::collections::{BTreeMap, HashSet};
        if !deliberation::is_available() {
            eprintln!("skipping: no reasoning backend (set JELLYSYNC_LIVE_TESTS=1 and sign in)");
            return;
        }
        let Ok(path) = std::env::var("JELLY_LME_PATH") else {
            eprintln!("set JELLY_LME_PATH to longmemeval_s_cleaned.json");
            return;
        };
        let Some(answer_model) = std::env::var("JELLY_LME_ANSWER_MODEL").ok().and_then(|n| crate::openai::model_by_name(&n)) else {
            panic!("set JELLY_LME_ANSWER_MODEL: an unpinned run is answered by whatever the proxy's flagship setting is");
        };
        let judge_model = std::env::var("JELLY_LME_JUDGE_MODEL").ok().and_then(|n| crate::openai::model_by_name(&n)).unwrap_or(crate::openai::MID_MODEL);
        let repeats: usize = std::env::var("JELLY_LME_REPEATS").ok().and_then(|s| s.parse().ok()).unwrap_or(1).max(1);
        let fixed: usize = std::env::var("JELLY_LME_FIXED_SEARCHES").ok().and_then(|s| s.parse().ok()).unwrap_or(2).max(1);
        let wanted: Option<Vec<String>> = std::env::var("JELLY_LME_CONDITIONS").ok().map(|s| s.split(',').map(|x| x.trim().to_uppercase()).collect());
        let arms: Vec<(&str, String, Condition)> =
            conditions(fixed).into_iter().filter(|(k, _, _)| wanted.as_ref().map_or(true, |w| w.iter().any(|x| x == k))).collect();
        eprintln!("[lme-c] answering with {answer_model} (pinned), judging with {judge_model}, {repeats} repeat(s)");
        for (k, label, _) in &arms {
            eprintln!("[lme-c] arm {k}: {label}");
        }
        let data = load_dataset(&path);
        // JELLY_LME_SHARD="i/n": this process takes every n-th of the picked
        // questions from the i-th, so n processes split one question set.
        let shard: Option<(usize, usize)> = std::env::var("JELLY_LME_SHARD")
            .ok()
            .and_then(|s| s.split_once('/').and_then(|(i, n)| Some((i.trim().parse().ok()?, n.trim().parse().ok()?))))
            .filter(|(i, n): &(usize, usize)| *n > 0 && i < n);
        let picked: Vec<&serde_json::Value> =
            pick(&data, "[lme-c]").into_iter().enumerate().filter(|(k, _)| shard.map_or(true, |(i, n)| k % n == i)).map(|(_, q)| q).collect();
        if let Some((i, n)) = shard {
            eprintln!("[lme-c] shard {i}/{n}: {} question(s)", picked.len());
        }

        #[derive(Default, Clone)]
        struct Tally {
            n: usize,
            correct: usize,
            scored_n: usize,
            scored_correct: usize,
            abs_n: usize,
            abs_correct: usize,
            refusals: usize,
            tools: usize,
            searches: usize,
            gained: usize,
            completed: usize,
            chars: usize,
            init_complete: usize,
            final_complete: usize,
            correct_given_complete: usize,
            correct_given_incomplete: usize,
            errors: usize,
        }
        let mut tally: BTreeMap<(String, usize), Tally> = BTreeMap::new();
        let started = std::time::Instant::now();

        for (qi, q) in picked.iter().enumerate() {
            let qid = q["question_id"].as_str().unwrap_or("?").to_string();
            let qtype = q["question_type"].as_str().unwrap_or("?").to_string();
            let abstention = qid.ends_with("_abs");
            let question = q["question"].as_str().unwrap_or("").to_string();
            let gold_answer = q["answer"].as_str().map(|s| s.to_string()).unwrap_or_else(|| q["answer"].to_string());
            let qdate = q["question_date"].as_str().unwrap_or("").to_string();
            let asked = format!("(Today is {qdate}.) {question}");
            let now_ms = lme_date_ms(&qdate).unwrap_or_else(crate::jobs::now_ms);
            let session_ids: Vec<&str> = q["haystack_session_ids"].as_array().map(|a| a.iter().filter_map(|v| v.as_str()).collect()).unwrap_or_default();
            let gold: HashSet<usize> = q["answer_session_ids"]
                .as_array()
                .map(|a| a.iter().filter_map(|v| v.as_str()).filter_map(|g| session_ids.iter().position(|s| *s == g)).collect())
                .unwrap_or_default();

            let hay = ingest(q);
            let turns = if abstention { Vec::new() } else { gold_turns(q, &gold, &hay) };
            let gold_chunks: HashSet<i64> = turns.iter().filter_map(|t| t.chunk).collect();
            let oracle = oracle_items(&turns, &hay);
            let distractors: Vec<String> = {
                let fused = crate::memory_search::search(&hay.storage, &hay.vectors, question.trim(), now_ms, None, None);
                fused
                    .hits
                    .iter()
                    .filter_map(|h| match h {
                        MemoryHit::Event(e) if !gold_chunks.contains(&e.id) => {
                            Some(format!("{} -- {}\n{}", e.app_name, e.window_title.as_deref().unwrap_or(""), e.content))
                        }
                        _ => None,
                    })
                    .take(DISTRACTORS)
                    .collect()
            };

            for rep in 0..repeats {
                for (key, _, arm) in &arms {
                    let is_oracle = matches!(arm, Condition::Oracle | Condition::OracleDistractors);
                    if is_oracle && abstention {
                        continue; // no evidence to give; the oracle arms are n=46
                    }
                    // Every block above CONTEXT must be empty, or an earlier
                    // arm's answer would be in this arm's prompt.
                    let above = [
                        crate::profile::about_block(&hay.storage),
                        crate::profile::told_block(&hay.storage),
                        crate::profile::open_loops_block(&hay.storage),
                        crate::profile::standing_instructions_block(&hay.storage),
                        crate::profile::conversation_block(&hay.storage, None),
                    ];
                    assert!(above.iter().all(|b| b.is_empty()), "a block above CONTEXT is not empty before arm {key} of {qid}: {above:?}");

                    eprintln!("[lme-c-go] qid={qid} arm={key} rep={}", rep + 1);
                    crate::openai::set_model_override(Some(answer_model));
                    let (answer, context, results, errored) = match arm {
                        Condition::Jelly(budget, policy) => {
                            match crate::commands::ask_jelly_core_for_eval(&hay.storage, &hay.vectors, &asked, now_ms, *budget, *policy) {
                                Ok(r) => (r.answer, r.prompt_context, r.tool_results, false),
                                Err(e) => (format!("(error: {e})"), String::new(), Vec::new(), true),
                            }
                        }
                        Condition::Oracle | Condition::OracleDistractors => {
                            let items = if matches!(arm, Condition::Oracle) { oracle.clone() } else { among_distractors(&oracle, &distractors, &qid) };
                            let context = numbered(&items);
                            let prompt = format!("CONTEXT:\n{context}\n\nQUESTION: {asked}");
                            let none = |_: &str, _: &serde_json::Value| String::new();
                            match deliberation::ask_with_tools(&prompt, &[], &none, crate::openai::SearchPolicy::Off) {
                                Ok(a) => (if a.contains(crate::commands::REFUSAL) { crate::commands::REFUSAL.to_string() } else { a }, context, Vec::new(), false),
                                Err(e) => (format!("(error: {})", e.0), context, Vec::new(), true),
                            }
                        }
                    };
                    crate::openai::set_model_override(None);
                    // An error is not a verdict: recorded as a FAIL it would
                    // read as the arm answering badly.
                    assert!(!errored, "arm {key} of {qid} errored, stopping: {answer}");
                    // Nothing the arm said may reach the next arm.
                    for id in [crate::profile::conversation_block(&hay.storage, None)].iter().filter(|b| !b.is_empty()) {
                        panic!("arm {key} of {qid} left a conversation behind: {id}");
                    }

                    let verdict = !errored && judge(&qtype, abstention, &question, &gold_answer, &answer, judge_model);
                    let refused = answer.contains(crate::commands::REFUSAL);
                    let searches = results.iter().filter(|(c, _)| c.starts_with("search_memory")).count();
                    let yields = search_yield(&context, &results, &turns);
                    let initial = Prompt::new(&context);
                    let everything = Prompt::new(&format!("{context}\n\n{}", results.iter().map(|(_, r)| r.as_str()).collect::<Vec<_>>().join("\n\n")));
                    let complete = |p: &Prompt| !turns.is_empty() && turns.iter().all(|t| p.coverage(&t.words) >= TURN_COVERAGE);
                    let init_ok = turns.iter().filter(|t| initial.coverage(&t.words) >= TURN_COVERAGE).count();
                    let final_ok = turns.iter().filter(|t| everything.coverage(&t.words) >= TURN_COVERAGE).count();
                    let spans: Vec<&Vec<String>> = turns.iter().filter_map(|t| t.span.as_ref()).collect();
                    let span_of = |p: &Prompt| if spans.is_empty() { None } else { Some(spans.iter().any(|s| p.contains(s))) };

                    let t = tally.entry((key.to_string(), rep + 1)).or_default();
                    t.n += 1;
                    t.correct += verdict as usize;
                    t.refusals += refused as usize;
                    t.errors += errored as usize;
                    t.tools += results.len();
                    t.searches += searches;
                    t.gained += yields.iter().filter(|y| y.0).count();
                    t.completed += yields.iter().filter(|y| y.1).count();
                    t.chars += context.chars().count();
                    if abstention {
                        t.abs_n += 1;
                        t.abs_correct += verdict as usize;
                    } else {
                        t.scored_n += 1;
                        t.scored_correct += verdict as usize;
                        if complete(&initial) {
                            t.init_complete += 1;
                            t.correct_given_complete += verdict as usize;
                        } else {
                            t.correct_given_incomplete += verdict as usize;
                        }
                        t.final_complete += complete(&everything) as usize;
                    }
                    eprintln!(
                        "[lme-c] qid={qid} type={qtype}{} arm={key} rep={} verdict={} refused={} tools={} searches={} gained={} completed={} tokens={} init_turns={init_ok}/{n} init_span={} final_turns={final_ok}/{n} final_span={} | {}",
                        if abstention { "(abs)" } else { "" },
                        rep + 1,
                        if verdict { "PASS" } else { "FAIL" },
                        refused,
                        results.len(),
                        searches,
                        yields.iter().filter(|y| y.0).count(),
                        yields.iter().filter(|y| y.1).count(),
                        context.chars().count() / 4,
                        yes_no(span_of(&initial)),
                        yes_no(span_of(&everything)),
                        answer.chars().take(160).collect::<String>().replace('\n', " "),
                        n = turns.len(),
                    );
                    for (call, _) in &results {
                        eprintln!("[lme-c-tool] qid={qid} arm={key} rep={} {}", rep + 1, call.chars().take(200).collect::<String>());
                    }
                }
            }
            eprintln!("[lme-c] {}/{} done, {:.0} s", qi + 1, picked.len(), started.elapsed().as_secs_f64());
        }

        let (cost, input, output) = bill("[lme-c]");
        let pct = |x: usize, of: usize| if of == 0 { "-".to_string() } else { format!("{:.0}%", x as f64 / of as f64 * 100.0) };
        eprintln!("\n[lme-c] ===== controlled arms: answers on n=50 (46 scored + 4 abstention); evidence on the 46 =====");
        eprintln!(
            "[lme-c] {:<4} {:>3} {:<32} {:>9} {:>9} {:>7} {:>6} {:>7} {:>9} {:>11} {:>12} {:>16} {:>18} {:>6}",
            "arm", "rep", "", "all(n=50)", "scored46", "abs(4)", "refuse", "~tokens", "searches", "gained/done", "init compl.", "final compl.", "pass|compl/incompl", "errors"
        );
        for ((key, rep), t) in &tally {
            let label = arms.iter().find(|(k, _, _)| k == key).map(|(_, l, _)| l.as_str()).unwrap_or("");
            eprintln!(
                "[lme-c] {:<4} {:>3} {:<32} {:>9} {:>9} {:>7} {:>6} {:>7} {:>9} {:>11} {:>12} {:>16} {:>18} {:>6}",
                key,
                rep,
                label,
                format!("{}/{}", t.correct, t.n),
                format!("{}/{}", t.scored_correct, t.scored_n),
                if t.abs_n == 0 { "-".to_string() } else { format!("{}/{}", t.abs_correct, t.abs_n) },
                t.refusals,
                t.chars / t.n.max(1) / 4,
                t.searches,
                format!("{}/{}", t.gained, t.completed),
                format!("{}/{} {}", t.init_complete, t.scored_n, pct(t.init_complete, t.scored_n)),
                format!("{}/{} {}", t.final_complete, t.scored_n, pct(t.final_complete, t.scored_n)),
                format!("{}/{} | {}/{}", t.correct_given_complete, t.init_complete, t.correct_given_incomplete, t.scored_n - t.init_complete),
                t.errors
            );
        }
        eprintln!("[lme-c] tokens in={input} out={output}; cost ${cost:.2}; {:.0} s", started.elapsed().as_secs_f64());
    }
}

/// BEAM (Tavakoli et al., "Beyond a Million Tokens", ICLR 2026), the 100K
/// split: 20 conversations of ~128K tokens, 20 probing questions each, two
/// per memory ability.
///
/// Jelly answers from its own memory -- the conversation ingested as dated
/// captures, retrieved by `memory_search`, rendered by `render_context`,
/// with the model free to search again -- and BEAM's own scorer judges it:
/// its judge prompt and model (gpt-4.1-mini, temperature 0), one call per
/// rubric item averaged, and event ordering scored by Kendall tau-b over
/// LLM-aligned lines. Prompts are read verbatim from a BEAM checkout by
/// `scripts/beam_prompts.py`, never retyped.
///
/// Three phases, each resumable question by question, so a run cut short by
/// the spending cap or by credit loses nothing: `answer` writes
/// `<out>/<conv>/jelly-<mode>.json` in BEAM's results format, `judge` writes
/// `evaluation-results-jelly-<mode>.json` beside it (BEAM's own
/// `report_results.py` reads both), `report` prints the table.
#[cfg(test)]
mod beam {
    use super::longmemeval::{words, Prompt, TURN_COVERAGE};
    use crate::storage::{EventWrite, Storage};
    use std::collections::{BTreeMap, HashMap};
    use std::hash::{Hash, Hasher};
    use std::path::{Path, PathBuf};

    const CHUNK_CHARS: usize = 2_500;
    const WHOLE: usize = 1_000_000;

    /// The one line added to BEAM's answer prompt, as the system message:
    /// that Jelly may search, which BEAM's retrieval baselines cannot.
    const SEARCH_NOTE: &str = "You can search the user's earlier conversations with the search_memory tool. When the CONTEXT does not hold what the QUESTION needs, search before answering; what a search returns counts as context.";

    struct Prompts {
        judge: String,
        answer: String,
        equivalence_system: String,
        equivalence_user: String,
    }

    fn load_prompts(path: &str) -> Prompts {
        let v: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(path).expect("read BEAM prompts json")).expect("parse BEAM prompts json");
        let get = |k: &str| v[k].as_str().unwrap_or_else(|| panic!("{k} missing from {path}")).to_string();
        Prompts { judge: get("judge"), answer: get("answer"), equivalence_system: get("equivalence_system"), equivalence_user: get("equivalence_user") }
    }

    /// "March-15-2024", noon local.
    fn anchor_ms(s: &str) -> Option<i64> {
        use chrono::TimeZone;
        let d = chrono::NaiveDate::parse_from_str(s.trim(), "%B-%d-%Y").ok()?;
        chrono::Local.from_local_datetime(&d.and_hms_opt(12, 0, 0)?).single().map(|t| t.timestamp_millis())
    }

    fn date_label(ms: i64) -> String {
        use chrono::TimeZone;
        chrono::Local.timestamp_millis_opt(ms).single().map(|t| t.format("%B %-d, %Y").to_string()).unwrap_or_default()
    }

    /// A message longer than `max` cut on line breaks, a single overlong line
    /// on a character boundary: code answers run to many thousands of
    /// characters, and one of them whole would be a prompt of its own.
    fn pieces(text: &str, max: usize) -> Vec<String> {
        let mut out = Vec::new();
        let mut cur = String::new();
        for line in text.split_inclusive('\n') {
            let mut line = line;
            while line.len() > max {
                let mut cut = max;
                while !line.is_char_boundary(cut) {
                    cut -= 1;
                }
                if !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                }
                out.push(line[..cut].to_string());
                line = &line[cut..];
            }
            if cur.len() + line.len() > max && !cur.is_empty() {
                out.push(std::mem::take(&mut cur));
            }
            cur.push_str(line);
        }
        if !cur.trim().is_empty() || out.is_empty() {
            out.push(cur);
        }
        out
    }

    /// Every message id a question names as its source, however the field
    /// nests them (a list, or a map of lists).
    fn source_ids(q: &serde_json::Value) -> Vec<i64> {
        fn walk(v: &serde_json::Value, out: &mut Vec<i64>) {
            match v {
                serde_json::Value::Number(n) => out.extend(n.as_i64()),
                serde_json::Value::Array(a) => a.iter().for_each(|x| walk(x, out)),
                serde_json::Value::Object(m) => m.values().for_each(|x| walk(x, out)),
                _ => {}
            }
        }
        let mut out = Vec::new();
        walk(&q["source_chat_ids"], &mut out);
        out.sort();
        out.dedup();
        out
    }

    struct Conversation {
        storage: Storage,
        vectors: crate::vector_store::VectorStore,
        tmp: PathBuf,
        /// A shared vector cache is kept; a private one is removed.
        keep_vectors: bool,
        /// Message id to its text, for evidence coverage.
        messages: HashMap<i64, String>,
        /// Message id to when its (first) capture is dated.
        captured_at: HashMap<i64, i64>,
        /// Capture (event) id to the messages it holds, whole or in part.
        holds: HashMap<i64, Vec<i64>>,
        now_ms: i64,
        chunks: usize,
        chars: usize,
    }

    impl Drop for Conversation {
        fn drop(&mut self) {
            if !self.keep_vectors {
                let _ = std::fs::remove_dir_all(&self.tmp);
            }
        }
    }

    /// `embed_batch`, waiting out a tokens-per-minute limit: parallel
    /// conversations of half a million tokens each reach it (2026-09-29).
    /// Any other failure is returned at once.
    fn embed_patiently(texts: &[String]) -> Result<Vec<Vec<f32>>, String> {
        // Up to about ten minutes of waiting: eight conversations loading at
        // once ask for several times the per-minute allowance.
        let mut waited = 0u64;
        let mut wait = 2u64;
        loop {
            match crate::openai::embed_batch(texts) {
                Ok(v) => return Ok(v),
                Err(e) if e.0.contains("Rate limit") && waited < 600 => {
                    std::thread::sleep(std::time::Duration::from_secs(wait));
                    waited += wait;
                    wait = (wait * 2).min(30);
                }
                Err(e) => return Err(e.0),
            }
        }
    }

    /// The chat file BEAM's own harness reads: the truncated one where it
    /// exists.
    fn chat_file(dir: &Path) -> PathBuf {
        let t = dir.join("chat_trunecated.json");
        if t.exists() {
            t
        } else {
            dir.join("chat.json")
        }
    }

    /// The conversation as Jelly would have captured it: each exchange group
    /// a session of dated captures of ~2,500 characters, cut on message
    /// boundaries, embedded in the cloud space. Every batch carries one date
    /// (its first message's anchor); captures inside it are a minute apart,
    /// in order.
    /// With `JELLY_BEAM_VECTOR_CACHE`, a conversation's vectors are built
    /// once and reused by every later run -- the store is rebuilt in the
    /// same order each time, so its event ids line up with the cached rows.
    /// Without it, each run embeds into a private folder of its own.
    fn ingest(dir: &Path, conv: &str) -> Conversation {
        let chat: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(chat_file(dir)).expect("read chat")).expect("parse chat");
        let storage = Storage::in_memory_for_tests();
        let split = dir.parent().and_then(|p| p.file_name()).map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
        let cache = std::env::var("JELLY_BEAM_VECTOR_CACHE").ok().filter(|v| !v.trim().is_empty());
        let keep_vectors = cache.is_some();
        let tmp = match &cache {
            Some(c) => PathBuf::from(c).join(format!("{split}-{conv}")),
            None => std::env::temp_dir().join(format!("jelly_beam_{split}_{conv}_{}", std::process::id())),
        };
        let cached = keep_vectors && tmp.join("complete").exists();
        if !cached {
            let _ = std::fs::remove_dir_all(&tmp);
        }
        let vectors = crate::rt::block_on(crate::vector_store::VectorStore::open_at(tmp.to_str().unwrap(), crate::openai::EMBED_DIMENSION));

        let mut messages = HashMap::new();
        let mut captured_at: HashMap<i64, i64> = HashMap::new();
        let mut holds: HashMap<i64, Vec<i64>> = HashMap::new();
        let (mut ids, mut texts) = (Vec::new(), Vec::new());
        let (mut session, mut chars, mut last_ms) = (0usize, 0usize, 0i64);
        let mut batch_ms: Option<i64> = None;
        for batch in chat.as_array().cloned().unwrap_or_default() {
            let turns = batch["turns"].as_array().cloned().unwrap_or_default();
            let anchor = turns.iter().flat_map(|t| t.as_array().cloned().unwrap_or_default()).find_map(|m| m["time_anchor"].as_str().and_then(anchor_ms));
            let base = anchor.or(batch_ms.map(|b| b + 86_400_000)).unwrap_or(0);
            batch_ms = Some(base);
            let mut minute = 0i64;
            for turn in turns {
                session += 1;
                let mut parts: Vec<String> = Vec::new();
                let mut part_messages: Vec<Vec<i64>> = Vec::new();
                let mut cur_messages: Vec<i64> = Vec::new();
                let mut cur = String::new();
                for m in turn.as_array().cloned().unwrap_or_default() {
                    let content = m["content"].as_str().unwrap_or("").trim().to_string();
                    if let Some(id) = m["id"].as_i64() {
                        messages.insert(id, content.clone());
                    }
                    let role = if m["role"].as_str() == Some("assistant") { "Assistant" } else { "User" };
                    for piece in pieces(&content, CHUNK_CHARS - 200) {
                        let line = format!("{role}: {}\n", piece.trim_end());
                        if !cur.is_empty() && cur.len() + line.len() > CHUNK_CHARS {
                            parts.push(std::mem::take(&mut cur));
                            part_messages.push(std::mem::take(&mut cur_messages));
                        }
                        cur.push_str(&line);
                        cur_messages.extend(m["id"].as_i64());
                    }
                }
                if !cur.trim().is_empty() {
                    parts.push(cur);
                    part_messages.push(cur_messages);
                }
                let total = parts.len();
                for (p, part) in parts.into_iter().enumerate() {
                    let content = format!("Chat with the assistant on {} (session {session}, part {}/{total})\n\n{part}", date_label(base), p + 1);
                    let mut h = std::collections::hash_map::DefaultHasher::new();
                    content.hash(&mut h);
                    let n = content.chars().count() as i64;
                    chars += n as usize;
                    if let EventWrite::Inserted(id) = storage.insert_event(
                        "Chat", None, Some(&format!("Chat on {}", date_label(base))), "chat", &content, &format!("{:016x}", h.finish()), n, 0,
                        crate::retrieval::simhash(&content), 1.0,
                    ) {
                        let ts = base + minute * 60_000;
                        minute += 1;
                        for id in &part_messages[p] {
                            captured_at.entry(*id).or_insert(ts);
                        }
                        holds.insert(id, part_messages[p].clone());
                        storage.backdate_event_for_tests(id, ts);
                        last_ms = last_ms.max(ts);
                        ids.push(id);
                        texts.push(content);
                    }
                }
            }
        }
        if cached {
            let want = ids.len().to_string();
            let have = std::fs::read_to_string(tmp.join("complete")).unwrap_or_default();
            assert_eq!(have.trim(), want, "[beam] vector cache for {split}-{conv} holds {have} captures, this ingest made {want}; delete {tmp:?}");
        } else {
            for (batch_ids, batch_texts) in ids.chunks(32).zip(texts.chunks(32)) {
                match embed_patiently(batch_texts) {
                    Ok(vecs) => {
                        let rows: Vec<(i64, Vec<f32>)> = batch_ids.iter().copied().zip(vecs).collect();
                        crate::rt::block_on(vectors.upsert_many(&rows)).expect("vector write");
                    }
                    // Keyword-only retrieval would be a different system.
                    Err(e) => panic!("[beam] embedding failed on conversation {conv}, stopping: {e}"),
                }
            }
            if keep_vectors {
                std::fs::write(tmp.join("complete"), ids.len().to_string()).expect("mark vector cache complete");
            }
        }
        // Asked the day after the last message.
        Conversation { storage, vectors, tmp, keep_vectors, messages, captured_at, holds, now_ms: last_ms + 86_400_000, chunks: ids.len(), chars }
    }

    struct Answered {
        text: String,
        context: String,
        tools: Vec<(String, String)>,
    }

    /// rubric's prompts for every question of the split, rendered by
    /// a script from the published benchmark prompts.
    struct RubricSet(serde_json::Value);

    impl RubricSet {
        fn row(&self, conv: &str, ability: &str, i: usize) -> &serde_json::Value {
            &self.0["conversations"][conv][ability][i]
        }
        fn sentinel(&self, key: &str) -> String {
            self.0["sentinels"][key].as_str().unwrap_or_else(|| panic!("sentinel {key} missing")).to_string()
        }
    }

    /// Jelly's evidence for a question: its captures in rank order, whole, as
    /// many as fit `tokens` (~ characters / 4), rendered by the ask path. One
    /// budget for both protocols -- the reference harness recalls up to 8,000 tokens.
    fn evidence(conv: &Conversation, question: &str, now_ms: i64, range: Option<(i64, i64)>, tokens: usize) -> String {
        let fused = crate::memory_search::search(&conv.storage, &conv.vectors, question, now_ms, range, None);
        let mut best = String::new();
        for k in 1..=fused.hits.len() {
            let text = crate::commands::render_context(&conv.storage, &fused.hits[..k], &fused.rest, WHOLE);
            if text.chars().count() / 4 > tokens {
                break;
            }
            best = text;
        }
        best
    }

    /// `evidence`, keeping the hits: the v2 router path needs them to know
    /// what the first retrieval already holds. Same budget, same order.
    fn evidence_hits(conv: &Conversation, question: &str, now_ms: i64, range: Option<(i64, i64)>, tokens: usize) -> (Vec<crate::memory_search::MemoryHit>, String, String) {
        let fused = crate::memory_search::search(&conv.storage, &conv.vectors, question, now_ms, range, None);
        let mut best = (0usize, String::new());
        for k in 1..=fused.hits.len() {
            let text = crate::commands::render_context(&conv.storage, &fused.hits[..k], &fused.rest, WHOLE);
            if text.chars().count() / 4 > tokens {
                break;
            }
            best = (k, text);
        }
        (fused.hits[..best.0].to_vec(), fused.rest, best.1)
    }

    /// Captures the v2 second search may add, beyond the first budget.
    const SECOND_TOKENS: usize = 4_000;

    /// The model reads `prompt` -- the protocol's own, Jelly's evidence in
    /// it. With search off it is one user message, as the reference harness sends it;
    /// with search on, the model may also call Jelly's memory tools.
    fn answer(conv: &Conversation, prompt: &str, context: String, model: &'static str, search: bool, now_ms: i64, reasoning: &'static str) -> Result<Answered, String> {
        if !search {
            let text = crate::openai::chat_with_model(&[("user", prompt)], "ask", model, None, reasoning).map_err(|e| e.0)?;
            return Ok(Answered { text, context, tools: Vec::new() });
        }
        let calls: std::cell::RefCell<Vec<(String, String)>> = Default::default();
        let handler = |name: &str, args: &serde_json::Value| {
            let result = crate::memory_tools::handle(&conv.storage, &conv.vectors, name, args, now_ms);
            calls.borrow_mut().push((format!("{name}({args})"), result.clone()));
            result
        };
        crate::openai::set_model_override(Some(model));
        let text = crate::openai::generate_with_tools(SEARCH_NOTE, prompt, crate::memory_tools::schemas(), "ask", &handler, crate::openai::SearchPolicy::Normal);
        crate::openai::set_model_override(None);
        Ok(Answered { text: text.map_err(|e| e.0)?, context, tools: calls.take() })
    }

    /// BEAM's `parse_json_response`, then its `repair_json` fallback reduced
    /// to the one field read: the score.
    fn judge_score(response: &str) -> Option<f64> {
        let r = response.trim();
        let fenced = r.strip_prefix("```").map(|x| x.trim_start_matches("json").trim_start()).and_then(|x| x.rfind("```").map(|end| &x[..end]));
        let candidates = [Some(r), fenced, r.find('{').and_then(|a| r[a..].find('}').map(|b| &r[a..=a + b]))];
        for c in candidates.into_iter().flatten() {
            if let Ok(v) = serde_json::from_str::<serde_json::Value>(c.trim()) {
                let s = &v["score"];
                if let Some(x) = s.as_f64().or_else(|| s.as_str().and_then(|t| t.trim().parse().ok())) {
                    return Some(x);
                }
            }
        }
        let at = r.find("\"score\"")?;
        let tail: String = r[at + 7..].chars().skip_while(|c| !c.is_ascii_digit()).take_while(|c| c.is_ascii_digit() || *c == '.').collect();
        tail.parse().ok()
    }

    /// scipy's `kendalltau(variant="b")`: pairs tied in either list count in
    /// that list's tie term, never as concordant or discordant. `None` where
    /// scipy returns nan (a list with no two distinct ranks).
    pub(super) fn kendall_tau_b(x: &[usize], y: &[usize]) -> Option<f64> {
        let n = x.len();
        let (mut con, mut dis, mut xtie, mut ytie, mut total) = (0i64, 0i64, 0i64, 0i64, 0i64);
        for i in 0..n {
            for j in i + 1..n {
                total += 1;
                let dx = x[i] as i64 - x[j] as i64;
                let dy = y[i] as i64 - y[j] as i64;
                if dx == 0 {
                    xtie += 1;
                }
                if dy == 0 {
                    ytie += 1;
                }
                if dx != 0 && dy != 0 {
                    if (dx > 0) == (dy > 0) {
                        con += 1;
                    } else {
                        dis += 1;
                    }
                }
            }
        }
        let denom = (((total - xtie) * (total - ytie)) as f64).sqrt();
        if denom == 0.0 {
            None
        } else {
            Some((con - dis) as f64 / denom)
        }
    }

    #[derive(Debug, PartialEq)]
    pub(super) struct Ordering {
        precision: f64,
        recall: f64,
        f1: f64,
        tau_norm: f64,
    }

    /// BEAM's `event_ordering_score` from the aligned lists onward.
    fn ordering_score(reference: &[String], system: &[String]) -> Ordering {
        let in_ref = |x: &String| reference.contains(x);
        let in_sys = |x: &String| system.contains(x);
        let mut shared: Vec<&String> = reference.iter().filter(|x| in_sys(x)).collect();
        shared.sort();
        shared.dedup();
        let tp = shared.len() as f64;
        let fp = system.iter().filter(|x| !in_ref(x)).count() as f64;
        let fneg = reference.iter().filter(|x| !in_sys(x)).count() as f64;
        let precision = if tp + fp > 0.0 { tp / (tp + fp) } else { 0.0 };
        let recall = if tp + fneg > 0.0 { tp / (tp + fneg) } else { 0.0 };
        let f1 = if precision + recall > 0.0 { 2.0 * precision * recall / (precision + recall) } else { 0.0 };
        let mut union: Vec<&String> = Vec::new();
        for x in reference.iter().chain(system.iter()) {
            if !union.contains(&x) {
                union.push(x);
            }
        }
        let tie = union.len() + 1;
        // A dict built in order: a repeated item keeps its LAST position.
        let rank = |seq: &[String]| -> Vec<usize> {
            let mut r: HashMap<&String, usize> = HashMap::new();
            for (i, item) in seq.iter().enumerate() {
                r.insert(item, i + 1);
            }
            union.iter().map(|u| *r.get(u).unwrap_or(&tie)).collect()
        };
        let tau_norm = kendall_tau_b(&rank(reference), &rank(system)).map(|t| (t + 1.0) / 2.0).unwrap_or(f64::NAN);
        Ordering { precision, recall, f1, tau_norm }
    }

    fn judge_call(messages: &[(&str, &str)], model: &'static str, format: Option<serde_json::Value>) -> String {
        crate::openai::chat_with_model(messages, "eval", model, format, "none").unwrap_or_else(|e| panic!("[beam] judge call failed, stopping: {}", e.0))
    }

    /// One rubric item, BEAM's unified judge prompt.
    fn rubric_item(prompts: &Prompts, item: &str, response: &str, model: &'static str) -> serde_json::Value {
        let prompt = prompts.judge.replace("<rubric_item>", item).replace("<llm_response>", response);
        let raw = judge_call(&[("user", &prompt)], model, None);
        let score = judge_score(&raw);
        serde_json::json!({"score": score.unwrap_or(0.0), "raw": raw, "parsed": score.is_some()})
    }

    /// BEAM's `llm_equivalence`: the two messages as it sends them, "yes"
    /// anywhere in the lowercased reply.
    fn equivalent(prompts: &Prompts, reference: &str, system: &str, model: &'static str) -> bool {
        let user = prompts.equivalence_user.replace("{first_paragraph}", reference).replace("{second_paragraph}", system);
        judge_call(&[("system", &prompts.equivalence_system), ("user", &user)], model, None).to_lowercase().contains("yes")
    }

    /// BEAM's `align_with_llm`: each answer line takes the first unused
    /// reference item the judge calls the same event.
    fn align(prompts: &Prompts, reference: &[String], system: &[String], model: &'static str) -> Vec<String> {
        let mut used = vec![false; reference.len()];
        system
            .iter()
            .map(|s| {
                for (i, r) in reference.iter().enumerate() {
                    if !used[i] && equivalent(prompts, r, s, model) {
                        used[i] = true;
                        return r.clone();
                    }
                }
                s.clone()
            })
            .collect()
    }

    fn evaluate(prompts: &Prompts, ability: &str, rubric: &[String], response: &str, model: &'static str) -> serde_json::Value {
        let items: Vec<serde_json::Value> = rubric.iter().map(|r| rubric_item(prompts, r, response, model)).collect();
        let llm_judge_score = items.iter().map(|x| x["score"].as_f64().unwrap_or(0.0)).sum::<f64>() / rubric.len().max(1) as f64;
        let mut out = serde_json::json!({"llm_judge_score": llm_judge_score, "llm_judge_responses": items});
        if ability == "event_ordering" {
            // Python's str.split("\n"): blank lines and preambles included.
            let system: Vec<String> = response.split('\n').map(str::to_string).collect();
            let aligned = align(prompts, rubric, &system, model);
            let o = ordering_score(rubric, &aligned);
            out["precision"] = o.precision.into();
            out["recall"] = o.recall.into();
            out["f1"] = o.f1.into();
            out["tau_norm"] = if o.tau_norm.is_nan() { serde_json::Value::Null } else { o.tau_norm.into() };
            out["final_score"] = if o.tau_norm.is_nan() { serde_json::Value::Null } else { (o.tau_norm * o.f1).into() };
        }
        out
    }

    /// the reference `llm.complete_json` schema wrapper.
    fn strict_json(properties: serde_json::Value, required: &[&str]) -> serde_json::Value {
        serde_json::json!({
            "type": "json_schema",
            "json_schema": {"name": "benchmark_response", "strict": true,
                "schema": {"type": "object", "properties": properties, "required": required, "additionalProperties": false}},
        })
    }

    /// `complete_json`'s parse: the reply, or the one object inside it.
    fn reply_json(text: &str) -> Option<serde_json::Value> {
        serde_json::from_str(text).ok().or_else(|| {
            let (a, b) = (text.find('{')?, text.rfind('}')?);
            (b > a).then(|| serde_json::from_str(&text[a..=b]).ok()).flatten()
        })
    }

    /// scoring.py's `list_items`: a numbered or bulleted list's lines,
    /// without their numbers or bullets, blank lines dropped.
    fn list_items(text: &str) -> Vec<String> {
        text.trim()
            .lines()
            .filter_map(|line| {
                let t = line.trim_start();
                let digits = t.chars().take_while(|c| c.is_ascii_digit()).count();
                let rest = if digits > 0 && t[digits..].starts_with(['.', ')']) {
                    &t[digits + 1..]
                } else if t.starts_with(['-', '*']) {
                    &t[1..]
                } else {
                    t
                };
                let item = rest.trim();
                (!item.is_empty()).then(|| item.to_string())
            })
            .collect()
    }

    /// scoring.py's `ordering_score`: every topic ranked in both orders, one
    /// missing from an order ranked after everything in it; tau-b mapped to
    /// 0-1, and 0 where scipy gives nan.
    fn rubric_order_score(reference: &[String], answer: &[String]) -> f64 {
        let mut topics: Vec<&String> = Vec::new();
        for t in reference.iter().chain(answer.iter()) {
            if !topics.contains(&t) {
                topics.push(t);
            }
        }
        let missing = topics.len() + 1;
        let ranks = |order: &[String]| -> Vec<usize> {
            let mut pos: HashMap<&String, usize> = HashMap::new();
            for (i, t) in order.iter().enumerate() {
                pos.insert(t, i + 1);
            }
            topics.iter().map(|t| *pos.get(t).unwrap_or(&missing)).collect()
        };
        kendall_tau_b(&ranks(reference), &ranks(answer)).map(|t| (t + 1.0) / 2.0).unwrap_or(0.0)
    }

    /// Rubric scoring: rubric items judged with
    /// the question in view, each score rounded (from 0.75 counts as 1, from
    /// 0.25 as 0.5); event ordering matched against the annotated topics and
    /// scored by tau alone, an unrelated order about 0.5.
    fn evaluate_rubric(x: &RubricSet, row: &serde_json::Value, ability: &str, response: &str, model: &'static str) -> serde_json::Value {
        if ability == "event_ordering" {
            let mut reference: Vec<String> = row["reference"].as_array().cloned().unwrap_or_default().iter().filter_map(|r| r.as_str().map(str::to_string)).collect();
            if reference.is_empty() {
                reference = list_items(row["gold"].as_str().unwrap_or(""));
            }
            let items = list_items(response);
            if reference.is_empty() || items.is_empty() {
                return serde_json::json!({"score": 0.0, "method": "event_ordering", "reference": reference, "answer": items});
            }
            let (a, b) = (x.sentinel("a"), x.sentinel("b"));
            let template = x.0["equivalence"].as_str().unwrap_or("");
            let format = strict_json(serde_json::json!({"answer": {"type": "string", "description": "YES or NO"}}), &["answer"]);
            let mut used = vec![false; reference.len()];
            let renamed: Vec<String> = items
                .iter()
                .map(|item| {
                    for (i, topic) in reference.iter().enumerate() {
                        if used[i] {
                            continue;
                        }
                        let prompt = template.replace(&a, topic).replace(&b, item);
                        let reply = judge_call(&[("user", &prompt)], model, Some(format.clone()));
                        let yes = reply_json(&reply).and_then(|v| v["answer"].as_str().map(|s| s.trim().to_uppercase().starts_with("YES"))).unwrap_or(false);
                        if yes {
                            used[i] = true;
                            return topic.clone();
                        }
                    }
                    item.clone()
                })
                .collect();
            let score = rubric_order_score(&reference, &renamed);
            return serde_json::json!({"score": score, "method": "event_ordering", "reference": reference, "answer": renamed});
        }
        let prompts: Vec<String> = row["judge_prompts"].as_array().cloned().unwrap_or_default().iter().filter_map(|p| p.as_str().map(str::to_string)).collect();
        if prompts.is_empty() {
            return serde_json::json!({"score": 0.0, "method": "rubric", "note": "the question has no rubric"});
        }
        let sentinel = x.sentinel("answer");
        let format = strict_json(
            serde_json::json!({"score": {"type": "number", "description": "Score: 0.0, 0.5, or 1.0"}, "reason": {"type": "string"}}),
            &["score", "reason"],
        );
        let items: Vec<serde_json::Value> = prompts
            .iter()
            .map(|p| {
                let reply = judge_call(&[("user", &p.replace(&sentinel, response))], model, Some(format.clone()));
                let raw = reply_json(&reply).and_then(|v| v["score"].as_f64()).unwrap_or(0.0);
                let rounded = if raw >= 0.75 { 1.0 } else if raw >= 0.25 { 0.5 } else { 0.0 };
                serde_json::json!({"rawScore": raw, "score": rounded, "reply": reply})
            })
            .collect();
        let score = items.iter().map(|i| i["score"].as_f64().unwrap_or(0.0)).sum::<f64>() / items.len() as f64;
        serde_json::json!({"score": score, "method": "rubric", "items": items})
    }

    /// The score BEAM's `report_results.py` takes for one question.
    fn official(ability: &str, eval: &serde_json::Value) -> f64 {
        if let Some(score) = eval["score"].as_f64() {
            return score;
        }
        if ability == "event_ordering" {
            eval["tau_norm"].as_f64().unwrap_or(f64::NAN)
        } else {
            eval["llm_judge_score"].as_f64().unwrap_or(0.0)
        }
    }

    fn read_json(path: &Path) -> Option<serde_json::Value> {
        serde_json::from_str(&std::fs::read_to_string(path).ok()?).ok()
    }

    fn write_json(path: &Path, v: &serde_json::Value) {
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, serde_json::to_string_pretty(v).unwrap()).expect("write results");
        std::fs::rename(&tmp, path).expect("move results into place");
    }

    /// Spent so far across every run into `out`: the per-conversation
    /// ledgers of earlier processes plus this one's unsaved spend.
    fn spent(out: &Path, mine: &HashMap<String, f64>) -> f64 {
        let mut total = crate::usage::spent_usd();
        for entry in std::fs::read_dir(out).into_iter().flatten().flatten() {
            let conv = entry.file_name().to_string_lossy().to_string();
            if let Some(v) = read_json(&entry.path().join("spend.json")) {
                total += v["usd"].as_f64().unwrap_or(0.0) - mine.get(&conv).copied().unwrap_or(0.0);
            }
        }
        total
    }

    fn conversations(spec: &str) -> Vec<String> {
        let mut out = Vec::new();
        for part in spec.split(',').map(str::trim).filter(|p| !p.is_empty()) {
            match part.split_once('-') {
                Some((a, b)) => out.extend((a.parse::<usize>().unwrap()..=b.parse::<usize>().unwrap()).map(|n| n.to_string())),
                None => out.push(part.to_string()),
            }
        }
        out
    }

    const ABILITIES: [&str; 10] = [
        "abstention", "contradiction_resolution", "event_ordering", "information_extraction", "instruction_following",
        "knowledge_update", "multi_session_reasoning", "preference_following", "summarization", "temporal_reasoning",
    ];

    /// Env: JELLY_BEAM_PATH (a BEAM checkout), JELLY_BEAM_PROMPTS (from
    /// scripts/beam_prompts.py), JELLY_BEAM_OUT, JELLY_BEAM_ANSWER_MODEL
    /// (required), JELLY_BEAM_MAX_USD (required: the cap across every run
    /// into OUT), JELLY_BEAM_CONVS ("1", "1-20", "1,4"), JELLY_BEAM_PHASE
    /// (answer | judge | report | all), JELLY_BEAM_MODE (beam: BEAM's own
    /// prompts and judge | rubric: the protocol behind the published
    /// leaderboard, which needs JELLY_BEAM_RUBRIC from
    /// the prompts file), JELLY_BEAM_TOKENS (evidence budget,
    /// 8000), JELLY_BEAM_SEARCH (off | on: Jelly's search tools),
    /// JELLY_BEAM_JUDGE_MODEL (gpt-4.1-mini, BEAM's).
    #[test]
    #[ignore]
    fn beam_100k() {
        // Also what loads the sign-in: a test binary never runs the app's
        // startup, and without this the first call reads as signed out.
        if !crate::deliberation::is_available() {
            eprintln!("skipping: no reasoning backend (set JELLYSYNC_LIVE_TESTS=1 and sign in)");
            return;
        }
        let env = |k: &str| std::env::var(k).ok().filter(|v| !v.trim().is_empty());
        let (Some(root), Some(prompts_path), Some(out)) = (env("JELLY_BEAM_PATH"), env("JELLY_BEAM_PROMPTS"), env("JELLY_BEAM_OUT")) else {
            eprintln!("set JELLY_BEAM_PATH, JELLY_BEAM_PROMPTS and JELLY_BEAM_OUT");
            return;
        };
        let answer_model = env("JELLY_BEAM_ANSWER_MODEL").and_then(|n| crate::openai::model_by_name(&n)).expect("set JELLY_BEAM_ANSWER_MODEL (pinned: the proxy swaps an unpinned flagship)");
        let judge_model = env("JELLY_BEAM_JUDGE_MODEL").and_then(|n| crate::openai::model_by_name(&n)).unwrap_or("gpt-4.1-mini");
        let cap: f64 = env("JELLY_BEAM_MAX_USD").and_then(|v| v.parse().ok()).expect("set JELLY_BEAM_MAX_USD");
        let mode = env("JELLY_BEAM_MODE").unwrap_or_else(|| "beam".to_string());
        let phase = env("JELLY_BEAM_PHASE").unwrap_or_else(|| "all".to_string());
        assert!(mode == "beam" || mode == "rubric", "JELLY_BEAM_MODE is beam or rubric");
        let tokens: usize = env("JELLY_BEAM_TOKENS").and_then(|v| v.parse().ok()).unwrap_or(8_000);
        let search = env("JELLY_BEAM_SEARCH").as_deref() == Some("on");
        // v2 (experimental): a router deciding a second search. Unset is
        // Jelly v1, the code path the frozen 87.57% ran.
        let router: Option<Box<dyn crate::second_search::Router>> = match env("JELLY_BEAM_ROUTER").as_deref() {
            None => None,
            Some("nano") => Some(Box::new(crate::second_search::ModelRouter)),
            Some("jev") => Some(Box::new(crate::second_search::JevRouter)),
            Some(other) => panic!("JELLY_BEAM_ROUTER is nano or jev, not {other:?}"),
        };
        let split_name = env("JELLY_BEAM_SPLIT").unwrap_or_else(|| "100K".to_string());
        // The answering model's reasoning effort: "none" is Jelly v1 and
        // the reference setting.
        let answer_reasoning: &'static str = match env("JELLY_BEAM_ANSWER_REASONING").as_deref() {
            None | Some("none") => "none",
            Some("low") => "low",
            Some("medium") => "medium",
            Some(other) => panic!("JELLY_BEAM_ANSWER_REASONING is none, low or medium, not {other:?}"),
        };
        // Evidence order: "rank" (relevance, Jelly v1) or "time" (a dated
        // timeline, oldest first).
        let timeline = match env("JELLY_BEAM_ORDER").as_deref() {
            None | Some("rank") => false,
            Some("time") => true,
            Some(other) => panic!("JELLY_BEAM_ORDER is rank or time, not {other:?}"),
        };
        // Which second search a router's route runs: `generic` (re-asks
        // memory_search, the first v2 dev runs) or `gather` (the
        // multi-evidence retriever).
        let gather_mode = match env("JELLY_BEAM_SECOND").as_deref() {
            None | Some("generic") => false,
            Some("gather") => true,
            Some(other) => panic!("JELLY_BEAM_SECOND is generic or gather, not {other:?}"),
        };
        let rubric_set = (mode == "rubric").then(|| {
            let path = env("JELLY_BEAM_RUBRIC").expect("set JELLY_BEAM_RUBRIC (the prompts file)");
            RubricSet(read_json(Path::new(&path)).expect("read rubric prompts"))
        });
        let convs = conversations(&env("JELLY_BEAM_CONVS").unwrap_or_else(|| "1-20".to_string()));
        let prompts = load_prompts(&prompts_path);
        let out = PathBuf::from(out);
        let split = Path::new(&root).join("chats").join(&split_name);
        let answers_name = format!("jelly-{mode}.json");
        // The judge in the name: a run judged by another model is another
        // result, never merged into this one.
        let eval_name = format!("evaluation-results-jelly-{mode}-{judge_model}.json");
        eprintln!(
            "[beam] {split_name} conversations {convs:?}, protocol {mode}, phase {phase}, answering {answer_model} from ~{tokens} tokens of evidence, search {}, router {}, judging {judge_model}, cap ${cap:.2}",
            if search { "on" } else { "off" },
            router.as_ref().map_or("none (v1)".to_string(), |r| format!("{} -> {} second search", r.name(), if gather_mode { "gather" } else { "generic" }))
        );
        eprintln!("[beam] answer reasoning {answer_reasoning}, evidence order {}", if timeline { "time" } else { "rank" });

        // Per-conversation spend as saved, so a resumed run adds to it.
        let mut saved: HashMap<String, f64> = HashMap::new();
        let save_spend = |conv: &str, before: f64, saved: &mut HashMap<String, f64>| {
            let dir = out.join(conv);
            let prior = read_json(&dir.join("spend.json")).and_then(|v| v["usd"].as_f64()).unwrap_or(0.0);
            let now = crate::usage::spent_usd();
            let usd = prior + (now - before);
            write_json(&dir.join("spend.json"), &serde_json::json!({"usd": usd}));
            saved.insert(conv.to_string(), saved.get(conv).copied().unwrap_or(0.0) + (now - before));
        };
        let check_cap = |saved: &HashMap<String, f64>| {
            let s = spent(&out, saved);
            assert!(s < cap, "[beam] spending cap reached: ${s:.2} of ${cap:.2}; results so far are saved, raise the cap to resume");
        };

        for conv in &convs {
            let dir = split.join(conv);
            let probing: serde_json::Value = read_json(&dir.join("probing_questions").join("probing_questions.json")).expect("probing questions");
            let conv_out = out.join(conv);
            std::fs::create_dir_all(&conv_out).unwrap();

            // Retrieval alone, no model: for every question, where each source
            // message's capture ranks in Jelly's full result list, and whether
            // all of them fit a token budget taken in rank order. Tells a
            // message search never finds from one it ranks too low to fit.
            if phase == "retrieval" {
                let c = ingest(&dir, conv);
                for ability in ABILITIES {
                    for (i, q) in probing[ability].as_array().cloned().unwrap_or_default().into_iter().enumerate() {
                        let gold = source_ids(&q);
                        if gold.is_empty() {
                            continue;
                        }
                        let question = q["question"].as_str().unwrap_or("");
                        let fused = crate::memory_search::search(&c.storage, &c.vectors, question, c.now_ms, None, None);
                        let events: Vec<Option<i64>> = fused.hits.iter().map(|h| match h { crate::memory_search::MemoryHit::Event(e) => Some(e.id), _ => None }).collect();
                        let rank_of = |m: &i64| events.iter().position(|e| e.is_some_and(|id| c.holds.get(&id).is_some_and(|ms| ms.contains(m)))).map(|p| p + 1);
                        let ranks: Vec<Option<usize>> = gold.iter().map(rank_of).collect();
                        // Tokens needed to reach the deepest source capture.
                        let deepest = ranks.iter().copied().collect::<Option<Vec<usize>>>().and_then(|r| r.into_iter().max());
                        let tokens_needed = deepest.map(|k| crate::commands::render_context(&c.storage, &fused.hits[..k], &fused.rest, WHOLE).chars().count() / 4);
                        eprintln!(
                            "[beam-r] conv={conv} ability={ability} i={i} hits={} gold={} found={} ranks={} tokens_needed={}",
                            fused.hits.len(),
                            gold.len(),
                            ranks.iter().filter(|r| r.is_some()).count(),
                            ranks.iter().map(|r| r.map_or("none".to_string(), |x| x.to_string())).collect::<Vec<_>>().join(","),
                            tokens_needed.map_or("never".to_string(), |t| t.to_string())
                        );
                    }
                }
                continue;
            }

            // v2 findability, no model calls: for each question whose first
            // retrieval missed cited messages, where each missing message's
            // capture ranks in a deep vector search (top 500) and how many of
            // the query's keywords it matches -- by the saved route's rewrite
            // and by the question. If a message is findable by neither, no
            // second search can bring it in.
            if phase == "findability" {
                let from = PathBuf::from(env("JELLY_BEAM_ROUTES_FROM").expect("set JELLY_BEAM_ROUTES_FROM (a v2 run's output dir)"));
                let diag = read_json(&from.join(conv).join("jelly-rubric.diag.json")).expect("routes from a v2 run");
                let c = ingest(&dir, conv);
                let mut captures_of: HashMap<i64, Vec<i64>> = HashMap::new();
                for (event, msgs) in &c.holds {
                    for m in msgs {
                        captures_of.entry(*m).or_default().push(*event);
                    }
                }
                for ability in ABILITIES {
                    for (i, q) in probing[ability].as_array().cloned().unwrap_or_default().into_iter().enumerate() {
                        let gold = source_ids(&q);
                        if gold.is_empty() {
                            continue;
                        }
                        let question = q["question"].as_str().unwrap_or("").to_string();
                        let as_of = rubric_set.as_ref().filter(|_| ability == "knowledge_update").and_then(|x| {
                            x.row(conv, ability, i)["updated_turns"].as_array()?.iter().filter_map(|t| t.as_str()?.parse::<i64>().ok()).filter_map(|id| c.captured_at.get(&id).copied()).max()
                        });
                        let now = as_of.unwrap_or(c.now_ms);
                        let (_, _, first_text) = evidence_hits(&c, &question, now, as_of.map(|t| (0, t + 1)), tokens);
                        let first = Prompt::new(&first_text);
                        let missing: Vec<i64> = gold.iter().copied().filter(|m| !c.messages.get(m).is_some_and(|t| first.coverage(&words(t)) >= TURN_COVERAGE)).collect();
                        if missing.is_empty() {
                            continue;
                        }
                        let rewrite = diag[ability][i]["v2"]["route"]["query_rewrite"].as_str().unwrap_or("").to_string();
                        let kind = diag[ability][i]["v2"]["route"]["search_type"].as_str().unwrap_or("?").to_string();
                        let queries: Vec<(&str, String)> = [("rewrite", rewrite.clone()), ("question", question.clone())].into_iter().filter(|(_, q)| !q.is_empty()).collect();
                        let mut cells: Vec<String> = Vec::new();
                        for m in &missing {
                            let caps = captures_of.get(m).cloned().unwrap_or_default();
                            let mut parts = vec![format!("msg{m}")];
                            for (label, query) in &queries {
                                let v = embed_patiently(&[query.clone()]).expect("query embedding").remove(0);
                                let near = crate::rt::block_on(c.vectors.search(&v, 500));
                                let rank = near.iter().position(|(id, _)| caps.contains(id)).map(|p| p + 1);
                                let terms = crate::retrieval::extract_keywords(query);
                                let kw = terms.iter().filter(|t| c.storage.search_events(t, 500).iter().any(|e| caps.contains(&e.id))).count();
                                parts.push(format!("{label}:vec={} kw={kw}/{}", rank.map_or("none".to_string(), |r| r.to_string()), terms.len()));
                            }
                            cells.push(parts.join(","));
                        }
                        eprintln!("[beam-f] conv={conv} ability={ability} i={i} route={kind} gold={} missing={} {}", gold.len(), missing.len(), cells.join(" "));
                    }
                }
                continue;
            }

            // v2 second-search replay, no model calls: every question whose
            // first retrieval missed cited messages gets each second-search
            // variant, with the kind Jev chose (broad recall where it chose
            // none, so the retriever is judged apart from the router) and,
            // where a variant uses one, the query gpt-5-nano wrote. Scored on
            // how many of the missing messages reach the evidence.
            if phase == "replay" {
                use crate::second_search::{gather, second_retrieval, GatherOptions, Route, SearchType};
                let routes = read_json(&PathBuf::from(env("JELLY_BEAM_ROUTES_FROM").expect("set JELLY_BEAM_ROUTES_FROM (Jev run)")).join(conv).join("jelly-rubric.diag.json")).expect("jev routes");
                let rewrites = read_json(&PathBuf::from(env("JELLY_BEAM_REWRITES_FROM").expect("set JELLY_BEAM_REWRITES_FROM (nano run)")).join(conv).join("jelly-rubric.diag.json")).expect("nano rewrites");
                let c = ingest(&dir, conv);
                for ability in ABILITIES {
                    for (i, q) in probing[ability].as_array().cloned().unwrap_or_default().into_iter().enumerate() {
                        let gold = source_ids(&q);
                        if gold.is_empty() {
                            continue;
                        }
                        let question = q["question"].as_str().unwrap_or("").to_string();
                        let as_of = rubric_set.as_ref().filter(|_| ability == "knowledge_update").and_then(|x| {
                            x.row(conv, ability, i)["updated_turns"].as_array()?.iter().filter_map(|t| t.as_str()?.parse::<i64>().ok()).filter_map(|id| c.captured_at.get(&id).copied()).max()
                        });
                        let now = as_of.unwrap_or(c.now_ms);
                        let range = as_of.map(|t| (0, t + 1));
                        let (hits, rest, first_text) = evidence_hits(&c, &question, now, range, tokens);
                        let covered = |text: &str| {
                            let p = Prompt::new(text);
                            gold.iter().filter(|m| c.messages.get(m).is_some_and(|t| p.coverage(&words(t)) >= TURN_COVERAGE)).count()
                        };
                        let first_n = covered(&first_text);
                        if first_n == gold.len() {
                            continue;
                        }
                        let jev = &routes[ability][i]["v2"]["route"];
                        let jev_kind = jev["search_type"].as_str().and_then(SearchType::from_key).unwrap_or(SearchType::None);
                        let jev_fired = jev["needs_second_search"].as_bool() == Some(true) && jev_kind != SearchType::None;
                        let kind = if jev_kind == SearchType::None { SearchType::BroadRecall } else { jev_kind };
                        let rewrite = rewrites[ability][i]["v2"]["route"]["query_rewrite"].as_str().unwrap_or("").to_string();
                        let route = |with_rewrite: bool| Route { needs_second_search: true, search_type: kind, confidence: 1.0, query_rewrite: if with_rewrite { rewrite.clone() } else { String::new() } };
                        let variants: Vec<(String, Box<dyn Fn() -> (Vec<crate::memory_search::MemoryHit>, usize)>)> = {
                            let mut v: Vec<(String, Box<dyn Fn() -> (Vec<crate::memory_search::MemoryHit>, usize)>)> = Vec::new();
                            let (st, vs, h) = (&c.storage, &c.vectors, &hits);
                            let (qq, rr) = (question.clone(), route(true));
                            v.push(("generic+rewrite@4k".into(), Box::new(move || second_retrieval(st, vs, &rr, &qq, now, range, h, 4_000))));
                            for (rw, label) in [(false, "q"), (true, "q+rewrite")] {
                                for (diverse, dl) in [(false, "rank"), (true, "spread")] {
                                    for k in [4_000usize, 8_000, 12_000] {
                                        let (qq, rr) = (question.clone(), route(rw));
                                        let opts = GatherOptions { extra_tokens: k, diverse, ..GatherOptions::default() };
                                        v.push((format!("gather-{dl}-{label}@{}k", k / 1000), Box::new(move || gather(st, vs, &rr, &qq, range, h, &opts))));
                                    }
                                }
                            }
                            v
                        };
                        let mut cells = Vec::new();
                        for (name, run) in &variants {
                            let (combined, added) = run();
                            let text = crate::commands::render_context(&c.storage, &combined, &rest, WHOLE);
                            cells.push(format!("{name}={}:{}:{}", covered(&text), added, text.chars().count() / 4));
                        }
                        eprintln!(
                            "[beam-x] conv={conv} ability={ability} i={i} gold={} first={first_n} jev={} kind={} {}",
                            gold.len(),
                            if jev_fired { "fired" } else { "quiet" },
                            kind.key(),
                            cells.join(" ")
                        );
                    }
                }
                continue;
            }

            if phase == "answer" || phase == "all" {
                let path = conv_out.join(&answers_name);
                let diag_path = conv_out.join(format!("jelly-{mode}.diag.json"));
                let mut answers = read_json(&path).unwrap_or_else(|| serde_json::json!({}));
                let mut diag = read_json(&diag_path).unwrap_or_else(|| serde_json::json!({}));
                let todo = ABILITIES.iter().map(|a| probing[*a].as_array().map_or(0, |q| q.len())).sum::<usize>()
                    - ABILITIES.iter().map(|a| answers[*a].as_array().map_or(0, |q| q.iter().filter(|x| x.get("llm_response").is_some()).count())).sum::<usize>();
                if todo > 0 {
                    let started = std::time::Instant::now();
                    let c = ingest(&dir, conv);
                    eprintln!("[beam] conversation {conv}: {} captures, {:.1}K chars, asked on {}", c.chunks, c.chars as f64 / 1e3, date_label(c.now_ms));
                    for ability in ABILITIES {
                        for (i, q) in probing[ability].as_array().cloned().unwrap_or_default().into_iter().enumerate() {
                            if answers[ability].get(i).and_then(|x| x.get("llm_response")).is_some() {
                                continue;
                            }
                            check_cap(&saved);
                            let before = crate::usage::spent_usd();
                            let question = q["question"].as_str().unwrap_or("").to_string();
                            // Asked at the end of the conversation -- except,
                            // under rubric's protocol, a knowledge update,
                            // asked as of the update it cites, with nothing
                            // later in memory.
                            let as_of = rubric_set.as_ref().filter(|_| ability == "knowledge_update").and_then(|x| {
                                x.row(conv, ability, i)["updated_turns"]
                                    .as_array()?
                                    .iter()
                                    .filter_map(|t| t.as_str()?.parse::<i64>().ok())
                                    .filter_map(|id| c.captured_at.get(&id).copied())
                                    .max()
                            });
                            let now = as_of.unwrap_or(c.now_ms);
                            let range = as_of.map(|t| (0, t + 1));
                            // v1: the first retrieval is the evidence. v2: a
                            // router reads it and may send a second search.
                            let mut v2 = serde_json::Value::Null;
                            let mut first_text = String::new();
                            let as_timeline = |mut hits: Vec<crate::memory_search::MemoryHit>| {
                                hits.sort_by_key(|h| match h {
                                    crate::memory_search::MemoryHit::Event(e) => (1, e.ts_utc),
                                    _ => (0, 0),
                                });
                                hits
                            };
                            let context = match &router {
                                None if timeline => {
                                    let (hits, rest, _) = evidence_hits(&c, &question, now, range, tokens);
                                    crate::commands::render_context(&c.storage, &as_timeline(hits), &rest, WHOLE)
                                }
                                None => evidence(&c, &question, now, range, tokens),
                                Some(r) => {
                                    let (hits, rest, text) = evidence_hits(&c, &question, now, range, tokens);
                                    let t0 = std::time::Instant::now();
                                    let routed = r.route(&question, &text);
                                    let router_ms = t0.elapsed().as_millis() as u64;
                                    let (route, error) = match routed {
                                        Ok(route) => (route, None),
                                        // As the app would: a router that fails
                                        // sends no second search. Counted.
                                        Err(e) => (crate::second_search::Route::none(), Some(e)),
                                    };
                                    let (combined, added) = if gather_mode {
                                        crate::second_search::gather(&c.storage, &c.vectors, &route, &question, range, &hits, &crate::second_search::GatherOptions::default())
                                    } else {
                                        crate::second_search::second_retrieval(&c.storage, &c.vectors, &route, &question, now, range, &hits, SECOND_TOKENS)
                                    };
                                    v2 = serde_json::json!({"router": r.name(), "route": route, "router_ms": router_ms, "router_error": error, "second_added": added});
                                    first_text = text.clone();
                                    if timeline {
                                        crate::commands::render_context(&c.storage, &as_timeline(combined), &rest, WHOLE)
                                    } else if added == 0 {
                                        text
                                    } else {
                                        crate::commands::render_context(&c.storage, &combined, &rest, WHOLE)
                                    }
                                }
                            };
                            let prompt = match &rubric_set {
                                Some(x) => x.row(conv, ability, i)["answer_prompt"].as_str().unwrap_or("").replace(&x.sentinel("context"), &context),
                                None => prompts.answer.replace("<context>", &context).replace("<question>", &question),
                            };
                            // A question asked "as of" an update must not
                            // search past it, and the search tool cannot be
                            // bounded in time: those answer from the bounded
                            // retrieval alone.
                            let t_answer = std::time::Instant::now();
                            let a = answer(&c, &prompt, context, answer_model, search && as_of.is_none(), now, answer_reasoning)
                                .unwrap_or_else(|e| panic!("[beam] answer failed on {conv}/{ability}/{i}, stopping: {e}"));
                            let answer_ms = t_answer.elapsed().as_millis() as u64;

                            let gold = source_ids(&q);
                            let initial = Prompt::new(&a.context);
                            let everything = Prompt::new(&format!("{}\n\n{}", a.context, a.tools.iter().map(|t| t.1.as_str()).collect::<Vec<_>>().join("\n\n")));
                            let present = |p: &Prompt| gold.iter().filter(|id| c.messages.get(id).is_some_and(|m| p.coverage(&words(m)) >= TURN_COVERAGE)).count();
                            let searches = a.tools.iter().filter(|t| t.0.starts_with("search_memory")).count();
                            eprintln!(
                                "[beam-q] conv={conv} ability={ability} i={i} tokens={} searches={searches} gold={} init={} final={} | {}",
                                a.context.chars().count() / 4,
                                gold.len(),
                                present(&initial),
                                present(&everything),
                                a.text.chars().take(140).collect::<String>().replace('\n', " / ")
                            );

                            let mut row = q.clone();
                            row["llm_response"] = a.text.clone().into();
                            if !answers[ability].is_array() {
                                answers[ability] = serde_json::json!([]);
                            }
                            let list = answers[ability].as_array_mut().unwrap();
                            while list.len() <= i {
                                list.push(serde_json::json!({}));
                            }
                            list[i] = row;
                            if !diag[ability].is_array() {
                                diag[ability] = serde_json::json!([]);
                            }
                            let d = diag[ability].as_array_mut().unwrap();
                            while d.len() <= i {
                                d.push(serde_json::json!({}));
                            }
                            d[i] = serde_json::json!({
                                "tokens": a.context.chars().count() / 4, "searches": searches, "tools": a.tools.iter().map(|t| t.0.clone()).collect::<Vec<_>>(),
                                "gold": gold.len(), "gold_in_prompt": present(&initial), "gold_after_search": present(&everything),
                                "answer_ms": answer_ms,
                            });
                            if !v2.is_null() {
                                v2["gold_in_first"] = present(&Prompt::new(&first_text)).into();
                                d[i]["v2"] = v2;
                            }
                            write_json(&path, &answers);
                            write_json(&diag_path, &diag);
                            save_spend(conv, before, &mut saved);
                        }
                    }
                    eprintln!("[beam] conversation {conv} answered in {:.0} s", started.elapsed().as_secs_f64());
                }
            }

            if phase == "judge" || phase == "all" {
                let Some(answers) = read_json(&conv_out.join(&answers_name)) else { continue };
                let path = conv_out.join(&eval_name);
                let mut evals = read_json(&path).unwrap_or_else(|| serde_json::json!({}));
                for ability in ABILITIES {
                    for (i, a) in answers[ability].as_array().cloned().unwrap_or_default().into_iter().enumerate() {
                        let Some(response) = a["llm_response"].as_str() else { continue };
                        if evals[ability].get(i).is_some_and(|x| x.get("score").is_some()) {
                            continue;
                        }
                        check_cap(&saved);
                        let before = crate::usage::spent_usd();
                        // The rubric from the probing file, as BEAM's
                        // `get_rubric` reads it.
                        let rubric: Vec<String> = probing[ability][i]["rubric"].as_array().cloned().unwrap_or_default().iter().filter_map(|r| r.as_str().map(str::to_string)).collect();
                        let e = match &rubric_set {
                            Some(x) => evaluate_rubric(x, x.row(conv, ability, i), ability, response, judge_model),
                            None => {
                                let mut e = evaluate(&prompts, ability, &rubric, response, judge_model);
                                e["score"] = official(ability, &e).into();
                                e
                            }
                        };
                        eprintln!("[beam-j] conv={conv} ability={ability} i={i} score={:.3}", e["score"].as_f64().unwrap_or(f64::NAN));
                        if !evals[ability].is_array() {
                            evals[ability] = serde_json::json!([]);
                        }
                        let list = evals[ability].as_array_mut().unwrap();
                        while list.len() <= i {
                            list.push(serde_json::json!({}));
                        }
                        list[i] = e;
                        write_json(&path, &evals);
                        save_spend(conv, before, &mut saved);
                    }
                }
            }
        }

        if phase == "report" || phase == "all" {
            report(&out, &convs, &mode, &answers_name, &eval_name);
        }
    }

    /// BEAM's `report_results.py`: each ability's mean per conversation,
    /// averaged over conversations; the headline is the mean of the ten.
    /// Alongside: the mean over every question (the per-question headline -- equal
    /// when every conversation has two per ability), the evidence Jelly put
    /// in front of the model, and the spend.
    fn report(out: &Path, convs: &[String], mode: &str, answers_name: &str, eval_name: &str) {
        let mut per_ability: BTreeMap<&str, Vec<f64>> = BTreeMap::new();
        let mut judge_eo: Vec<f64> = Vec::new();
        let mut all: Vec<f64> = Vec::new();
        let (mut complete, mut complete_score, mut incomplete, mut incomplete_score, mut labelled) = (0usize, 0.0f64, 0usize, 0.0f64, 0usize);
        let (mut searches, mut tokens, mut n, mut usd, mut done) = (0usize, 0usize, 0usize, 0.0f64, 0usize);
        let mut answer_ms: Vec<u64> = Vec::new();
        // v2 router: (triggered, first lacked evidence, second completed it)
        // per labelled question, plus route kinds, latency and errors.
        let mut routed: Vec<(bool, Option<bool>, bool, f64)> = Vec::new();
        let mut kinds: BTreeMap<String, usize> = BTreeMap::new();
        let (mut router_ms, mut router_errors, mut added) = (Vec::<u64>::new(), 0usize, 0usize);
        for conv in convs {
            let dir = out.join(conv);
            usd += read_json(&dir.join("spend.json")).and_then(|v| v["usd"].as_f64()).unwrap_or(0.0);
            let (Some(evals), Some(_)) = (read_json(&dir.join(eval_name)), read_json(&dir.join(answers_name))) else { continue };
            let diag = read_json(&dir.join(format!("jelly-{mode}.diag.json"))).unwrap_or_default();
            let full = ABILITIES.iter().all(|a| evals[*a].as_array().is_some_and(|l| !l.is_empty() && l.iter().all(|x| x.get("score").is_some())));
            if !full {
                eprintln!("[beam] conversation {conv} is not fully judged; left out of the table");
                continue;
            }
            done += 1;
            for ability in ABILITIES {
                let list = evals[ability].as_array().unwrap();
                let scores: Vec<f64> = list.iter().map(|e| official(ability, e)).collect();
                per_ability.entry(ability).or_default().push(scores.iter().sum::<f64>() / scores.len() as f64);
                if ability == "event_ordering" {
                    judge_eo.push(list.iter().map(|e| e["llm_judge_score"].as_f64().unwrap_or(0.0)).sum::<f64>() / list.len() as f64);
                }
                for (i, s) in scores.iter().enumerate() {
                    all.push(*s);
                    let d = &diag[ability][i];
                    n += 1;
                    answer_ms.extend(d["answer_ms"].as_u64());
                    let v2 = &d["v2"];
                    if !v2.is_null() {
                        let route = &v2["route"];
                        let acts = route["needs_second_search"].as_bool() == Some(true) && route["search_type"].as_str() != Some("none");
                        *kinds.entry(route["search_type"].as_str().unwrap_or("?").to_string()).or_default() += 1;
                        router_ms.extend(v2["router_ms"].as_u64());
                        router_errors += !v2["router_error"].is_null() as usize;
                        added += v2["second_added"].as_u64().unwrap_or(0) as usize;
                        let gold = d["gold"].as_u64().unwrap_or(0);
                        let lacked = (gold > 0).then(|| v2["gold_in_first"].as_u64().unwrap_or(0) < gold);
                        let completed = gold > 0 && lacked == Some(true) && d["gold_in_prompt"].as_u64() == Some(gold);
                        routed.push((acts, lacked, completed, *s));
                    }
                    searches += d["searches"].as_u64().unwrap_or(0) as usize;
                    tokens += d["tokens"].as_u64().unwrap_or(0) as usize;
                    let gold = d["gold"].as_u64().unwrap_or(0);
                    if gold > 0 {
                        labelled += 1;
                        if d["gold_in_prompt"].as_u64() == Some(gold) {
                            complete += 1;
                            complete_score += s;
                        } else {
                            incomplete += 1;
                            incomplete_score += s;
                        }
                    }
                }
            }
        }
        if done == 0 {
            eprintln!("[beam] nothing fully judged yet");
            return;
        }
        let mean = |v: &[f64]| v.iter().sum::<f64>() / v.len().max(1) as f64;
        eprintln!("\n[beam] ===== BEAM, Jelly ({mode}), {done} conversation(s), {} questions =====", all.len());
        let mut headline = Vec::new();
        for (ability, v) in &per_ability {
            eprintln!("[beam] {:<26} {:6.2}%", ability, mean(v) * 100.0);
            headline.push(mean(v));
        }
        eprintln!("[beam] {:<26} {:6.2}%   (mean of the ten abilities, as BEAM's report_results.py)", "OVERALL", mean(&headline) * 100.0);
        eprintln!("[beam] {:<26} {:6.2}%   (mean over questions, the per-question headline)", "overall, per question", mean(&all) * 100.0);
        eprintln!("[beam] {:<26} {:6.2}%   (event ordering by rubric judge instead of tau)", "event ordering, judge", mean(&judge_eo) * 100.0);
        eprintln!(
            "[beam] evidence: {labelled} questions name source messages; all of them in the prompt for {complete} (mean score {:.1}%), not all for {incomplete} (mean score {:.1}%)",
            complete_score / complete.max(1) as f64 * 100.0,
            incomplete_score / incomplete.max(1) as f64 * 100.0
        );
        eprintln!("[beam] per question: ~{} prompt tokens, {:.2} searches; spend so far ${usd:.2} (upper bound: uncached input at the cache-write rate)", tokens / n.max(1), searches as f64 / n.max(1) as f64);
        if !answer_ms.is_empty() {
            let mut v = answer_ms.clone();
            v.sort();
            eprintln!("[beam] answer latency: median {} ms, p90 {} ms", v[v.len() / 2], v[v.len() * 9 / 10]);
        }
        if !routed.is_empty() {
            let triggered = routed.iter().filter(|r| r.0).count();
            let labelled: Vec<&(bool, Option<bool>, bool, f64)> = routed.iter().filter(|r| r.1.is_some()).collect();
            let needed = labelled.iter().filter(|r| r.1 == Some(true)).count();
            let hit = labelled.iter().filter(|r| r.0 && r.1 == Some(true)).count();
            let unnecessary = labelled.iter().filter(|r| r.0 && r.1 == Some(false)).count();
            let fired_labelled = labelled.iter().filter(|r| r.0).count();
            let completed = labelled.iter().filter(|r| r.2).count();
            let mean = |v: Vec<f64>| if v.is_empty() { f64::NAN } else { v.iter().sum::<f64>() / v.len() as f64 * 100.0 };
            let mut ms = router_ms.clone();
            ms.sort();
            eprintln!(
                "[beam] router: second search on {triggered}/{} questions ({} captures added); routes {kinds:?}; {router_errors} router error(s); router latency median {} ms",
                routed.len(),
                added,
                ms.get(ms.len() / 2).copied().unwrap_or(0)
            );
            eprintln!(
                "[beam] router against the evidence ({} labelled questions, {needed} whose first retrieval lacked some): trigger precision {hit}/{fired_labelled}, recall {hit}/{needed}, unnecessary second searches {unnecessary}; second search completed the evidence for {completed}",
                labelled.len()
            );
            eprintln!(
                "[beam] mean score: triggered {:.1}% ({triggered}), not triggered {:.1}% ({})",
                mean(routed.iter().filter(|r| r.0).map(|r| r.3).collect()),
                mean(routed.iter().filter(|r| !r.0).map(|r| r.3).collect()),
                routed.len() - triggered
            );
        }
    }

    #[test]
    fn tau_b_matches_scipy() {
        // Reference values from scipy.stats.kendalltau(variant="b").
        let cases: [(&[usize], &[usize], f64); 6] = [
            (&[1, 2, 3, 4], &[1, 2, 3, 4], 1.0),
            (&[1, 2, 3, 4], &[4, 3, 2, 1], -1.0),
            (&[1, 2, 3, 5, 5], &[2, 1, 5, 3, 5], 0.4444444444444444),
            (&[1, 2, 3, 4, 4, 4], &[1, 3, 2, 4, 4, 4], 0.8333333333333335),
            (&[1, 2, 3, 6, 6], &[6, 6, 1, 2, 3], -0.4444444444444444),
            (&[1, 2, 3], &[3, 1, 2], -0.33333333333333337),
        ];
        for (x, y, want) in cases {
            let got = kendall_tau_b(x, y).unwrap();
            assert!((got - want).abs() < 1e-12, "{x:?} {y:?}: {got} != {want}");
        }
        assert_eq!(kendall_tau_b(&[1, 1], &[1, 2]), None);
    }

    /// BEAM's `event_ordering_score` on aligned lists, values from its own
    /// code: a preamble and a blank line count against the answer.
    #[test]
    fn ordering_score_matches_beam() {
        let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<String>>();
        let reference = s(&["A", "B", "C"]);
        let cases: [(&[&str], (f64, f64, f64, f64)); 4] = [
            (&["Here is the order:", "", "A", "B", "C"], (0.6, 1.0, 0.7499999999999999, 0.341886116991581)),
            (&["C", "A", "B"], (1.0, 1.0, 1.0, 0.3333333333333333)),
            (&["B", "", "x", ""], (0.25, 0.3333333333333333, 0.28571428571428575, 0.3888888888888889)),
            (&["A", "B", "C"], (1.0, 1.0, 1.0, 1.0)),
        ];
        for (system, (p, r, f, t)) in cases {
            let o = ordering_score(&reference, &s(system));
            for (got, want) in [(o.precision, p), (o.recall, r), (o.f1, f), (o.tau_norm, t)] {
                assert!((got - want).abs() < 1e-9, "{system:?}: {o:?}");
            }
        }
    }

    /// the reference `list_items` and `ordering_score`, values from its code.
    #[test]
    fn rubric_list_and_order_scores_match_the_reference() {
        assert_eq!(
            list_items("Here:\n\n1. Alpha\n2) Beta\n- Gamma\n* Delta\n  10. Epsilon\n12 apples"),
            vec!["Here:", "Alpha", "Beta", "Gamma", "Delta", "Epsilon", "12 apples"]
        );
        let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<String>>();
        let reference = s(&["A", "B", "C"]);
        for (answer, want) in [
            (&["A", "B", "C"][..], 1.0),
            (&["C", "A", "B"][..], 0.3333333333333333),
            (&["B", "x"][..], 0.4087129070824723),
            (&["C", "B", "A"][..], 0.0),
            (&["A"][..], 0.908248290463863),
        ] {
            let got = rubric_order_score(&reference, &s(answer));
            assert!((got - want).abs() < 1e-12, "{answer:?}: {got} != {want}");
        }
    }

    #[test]
    fn judge_scores_parse_the_ways_models_write_them() {
        assert_eq!(judge_score("{\"score\": 1.0, \"reason\": \"ok\"}"), Some(1.0));
        assert_eq!(judge_score("```json\n{\"score\": 0.5, \"reason\": \"partly\"}\n```"), Some(0.5));
        assert_eq!(judge_score("Here: {\"score\": \"0.0\", \"reason\": \"no\"} done"), Some(0.0));
        assert_eq!(judge_score("{\"score\": 1.0, \"reason\": \"unterminated"), Some(1.0));
        assert_eq!(judge_score("no json at all"), None);
    }

    #[test]
    fn long_messages_are_cut_on_lines_and_sources_flatten() {
        let text = format!("{}\n{}\n{}", "a".repeat(10), "b".repeat(30), "c".repeat(5));
        let p = pieces(&text, 20);
        assert!(p.iter().all(|x| x.len() <= 20), "{p:?}");
        assert_eq!(p.concat(), text, "nothing lost");
        assert_eq!(pieces("short", 20), vec!["short".to_string()]);
        let q = serde_json::json!({"source_chat_ids": {"first_statement": [58], "second_statement": [24, 58]}});
        assert_eq!(source_ids(&q), vec![24, 58]);
        assert_eq!(source_ids(&serde_json::json!({"source_chat_ids": [28]})), vec![28]);
        assert!(source_ids(&serde_json::json!({})).is_empty());
        assert_eq!(anchor_ms("March-15-2024").map(date_label).as_deref(), Some("March 15, 2024"));
        assert_eq!(conversations("1-3,7"), vec!["1", "2", "3", "7"]);
    }
}
