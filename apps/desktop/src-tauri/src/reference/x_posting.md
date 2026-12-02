---
name: posting-on-x
description: "What X's ranking rewards and punishes, as rules for writing and replying. Built into Smart Jelly for everyone; load it alongside the writer's own skills when drafting or reviewing an X post."
kind: guide
checked: 2026-10-07
---

# Posting on X

Background rules for drafting X posts. Each rule says how strong its evidence is:

- **code**: in X's published ranking code (github.com/xai-org/x-algorithm, `home-mixer/params/param.rs`, which X says is synced from production)
- **official**: stated by X staff or X's help pages
- **study**: a named dataset with a stated method
- **practice**: widely used by creators, consistent with the code, but not measured

The writer's own numbers beat everything here. If their own posts show something different, believe their posts.

## How X ranks a post

For each reader, X predicts how likely they are to take each action on a post. It then adds those predictions up, each multiplied by a weight. **Current weights (code):**

| Action | Weight |
|---|---|
| Copying the post's link to share it | 20 |
| Reply on an original post, between mutual follows | 20 (5 + 15) |
| Reply | 5 |
| Quote | 5 |
| Share by DM | 5 |
| Follow | 4 |
| Repost | 1 |
| Like | 0.5 |
| Opening a link | 0.2 |
| Opening a video | 0.07 |
| Report | −234 |
| Mute | −59 |
| "Not interested" | −48 |
| Block | −31 |

Weights multiply probabilities, and rare actions get big weights so they can count at all. So a share or a reply is worth far more than a like. One annoyed reader costs more than many likes earn.

## Writing a post

1. **Write something a reader would send to a specific person, or answer.** Link shares, DM shares and replies carry the biggest weights. Likes barely count. *code*
2. **Make it replyable.** A specific number, a disagreement, or a question gives people something to answer. "Personal AI should run on your machine. Cloud plus your data is not personal. Where do you draw the line?" is a post. A reaction line is not. *code (reply weight) + practice*
3. **One idea per post: a claim, a reason, then a question or a consequence.** Informative, specific wording beats vague wording on the same topic, but only modestly: in a study, a model picked the better of two wordings about two times in three. *study (Tan, Lee & Pang 2014)*
4. **Hook in the first line.** Readers decide to stop or scroll there, and dwell time is scored. *code (dwell) + practice*
5. **Write an original post when you want to reach new people.** Replies and reposts from accounts a reader doesn't follow are removed from For You. Quotes are original posts and can travel, but the writer's own data decides whether quoting helps them. *code*
6. **Make the post complete without the click.** Opening a link is worth only 0.2. On whether links are penalised, the evidence conflicts:
   - X's code shows no penalty, and X's head of product said in 2025 and 2026 that links are not down-ranked. *official*
   - A study of 18.8M posts found link posts from free accounts had almost no engagement. *study (Buffer 2025)*

   Default: put the point in the post. If a link is needed, test link-in-post against link-in-first-reply on the writer's own posts.
7. **Images help; video is a judgement call.** On the writer's own data, check which of their posts with images did best. A quality video view currently has weight 0 and opening a video 0.07, so "watch time past 10 seconds is a big boost" is not supported by today's code. *code*. Text-only posts had the highest median engagement rate in a large 2025 study. *study (Buffer)*
8. **No hashtags.** "The system doesn't need them anymore." *official (Dec 2024)*
9. **Don't stack posts.** Several posts from the same author in one feed are down-weighted against each other. One strong post beats five in an hour. *code (author diversity; exact values unpublished)*
10. **Threads don't add reach.** Only one branch of a conversation is shown in For You. Use a thread for depth, not distribution. *code*
11. **Stay in one area long enough.** X finds readers for posts by matching them to people who engage with similar posts. Jumping between unrelated topics makes that harder. *code (embedding retrieval) + practice*
12. **Post when the audience is awake.** Weekday mid-morning in the audience's time zone is the best-measured default. For a mostly US audience, that is about 7:00–8:30 PM in India. *study (Buffer, 8.7M posts)*. The writer's own results beat this default.
13. **A post lives about 48 hours in For You.** Small accounts may get an extra lift in the first 2 hours. *code (age filter; new-author boost is an experiment)*
14. **Don't bait outrage.** Mutes, "not interested", blocks and reports weigh far more than likes help, and readers say they don't want those posts. *code + study (PNAS Nexus 2025)*

## Replying

1. **Reply where the conversation already is,** under posts in the writer's area, not only under very large accounts. *practice*
2. **Add a fact, a correction, or a concrete take.** "Love this" earns nothing. *practice*
3. **When people reply to you, answer.** Replying to your own replies raised engagement by about 8%. *study (Buffer)*. The 2023 code had a separate, very heavy weight for "a reply the author engages with". Today's code has no such term. The heavy reply signal now is a reply between mutual follows on an original post. *code*
4. **Reply while the post is still moving,** in its first hours, not on a thread that has gone quiet. *practice; the 48-hour window is code*
5. **Don't reply-spam the same account or @mention repeatedly.** Spam classifiers run on every post. *code (visibility filtering)*

## Account

- **Followers see a post first.** If they don't engage, it rarely reaches anyone else. Replying within the writer's area helps X place them. *code (in-network first; new accounts face an engagement threshold) + practice*
- **Premium raises reply priority, by tier.** It does not rescue a post nobody engages with. Today's ranking code has no Premium multiplier. *official + code*
- **If reach suddenly drops to zero,** check Settings › Your account › Account status for a label. Ordinary low views with no label are not a shadowban. *official, practice*

## What to measure

- **Compare the writer's original posts with their own recent originals,** not with viral quotes from large accounts. *study (prediction works best against your own history)*
- **Replies and bookmarks over likes.** A post with five real replies usually travels further than one with twenty likes. *code (weights)*
- **Watch the first 30–60 minutes.** Early sharing speed is the best known predictor of how far a post spreads. That a post "never recovers" after a slow first hour is folklore. *study (early sharing) / unverified (the first-hour cutoff)*

## Sources (checked 2026-10-07)

1. xai-org/x-algorithm, README and `home-mixer/params/param.rs`: https://github.com/xai-org/x-algorithm
2. `docs/BIDIRECTIONAL_BOOST_CHANGE.md` (the mutual-follow reply boost): https://github.com/xai-org/x-algorithm/blob/main/docs/BIDIRECTIONAL_BOOST_CHANGE.md
3. twitter/the-algorithm-ml Heavy Ranker README (2023, superseded): https://github.com/twitter/the-algorithm-ml/blob/main/projects/home/recap/README.md
4. Buffer, links on X (2025): https://buffer.com/resources/links-on-x/
5. Buffer, best time to post (8.7M posts): https://buffer.com/resources/best-time-to-post-on-twitter-x/
6. Buffer, replying to comments: https://buffer.com/resources/replying-to-comments-boosts-engagement/
7. X head of product on links (2026): https://roboin.io/article/en/2026/04/13/x-denies-link-deboost-recommends-in-post-links/
8. Musk on hashtags (Dec 2024): https://usa.inquirer.net/162874/elon-musk-says-hashtags-look-ugly-no-need-to-use-them-on-x
9. Tan, Lee & Pang, "The effect of wording on message propagation", ACL 2014: https://arxiv.org/abs/1405.1438
10. Cheng et al., "Can Cascades be Predicted?", 2014: https://arxiv.org/abs/1403.4608
11. Milli et al., engagement ranking and divisive content, PNAS Nexus 2025: https://www.ncbi.nlm.nih.gov/pmc/articles/PMC11894805/
