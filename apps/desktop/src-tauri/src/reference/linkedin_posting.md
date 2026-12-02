---
name: posting-on-linkedin
description: "What LinkedIn's feed rewards and punishes, as rules for writing and commenting. Built into Smart Jelly for everyone; load it alongside the writer's own skills when drafting or reviewing a LinkedIn post."
kind: guide
checked: 2026-10-07
---

# Posting on LinkedIn

Background rules for drafting LinkedIn posts. Each rule says how strong its evidence is:

- **engineering**: in LinkedIn's own engineering writing about the feed (its engineering blog and papers)
- **official**: stated by LinkedIn staff or LinkedIn's help pages
- **study**: a named dataset with a stated method
- **practice**: widely used by writers, consistent with the above, but not measured

Unlike X, LinkedIn has not published its ranking code or its weights. Any exact multiplier you read online ("comments are worth 15 likes") is a guess. The writer's own numbers beat everything here. If their own posts show something different, believe their posts.

## How LinkedIn ranks a post

Since March 2026, one language model reads each post as text and judges whether a given reader will find it worth their time. *engineering (March 2026)*

- **The model reads:** the post's format, the author's name, headline, company and industry, the post's engagement so far, and the post text. *engineering*
- **It knows the reader through their profile** (work history, skills, education) and the last thousand or so posts they engaged with, in order. *engineering*
- **It predicts two kinds of response.** Quiet ones: a click, a skip, or reading for a long time. Active ones: a like, a comment or a share. *engineering*
- **Popularity counts, relative to other posts.** Engagement is turned into a percentile ("in the 71st percentile of views"), refreshed within minutes as a post gains engagement. *engineering*
- **It finds readers beyond the writer's network,** by matching the post's topic to what readers care about, "expressed in different terminology than you might use". *engineering*

So a post travels when the people it reaches stop, read and respond, and when its topic fits who wrote it.

## Writing a post

1. **Earn the "…see more" click in the opening line or two.** Only the first ~140 characters show on a phone and ~210 on a computer before the fold. Whether a reader expands the post and how long they stay are scored. *engineering (dwell time and clicks are scored); the fold widths are observed, not published*
2. **Write about what the headline says you know.** The model reads the author's headline and industry next to the post. A founder writing about building gets matched to readers who care about building. Posts far outside that area have a harder time finding readers. *engineering + practice*
3. **Share knowledge or a real experience with specifics.** LinkedIn says it favours posts that "spark substantive professional debates". Concrete numbers, a decision and why, a mistake and its cost, all give people something to answer. *official (2026) + practice*
4. **Invite a real answer, never a token one.** "Comment YES if you agree", "Agree?", "tag someone" and poll-baiting get lower visibility. A specific question people actually have an opinion on is fine. *official (2026)*
5. **Make the post worth saving.** A how-to, a checklist, a breakdown someone will come back to. In a study of 3M+ posts, one save went with about five times the reach of one like, and document (PDF carousel) posts held 13% of all saves on 5% of the posts. *study (AuthoredUp, Mar 2025–Feb 2026)*
6. **Keep the point in the post. Links cost reach, and the comment trick does not dodge it.** Across 567k posts, posts with a link preview card had about half the median impressions of posts without a link. Since May 2026, against the same author's link-free posts: a typed URL was 21% lower, a link card 19% lower, and a "link in the comments" line 16% lower. LinkedIn has never confirmed a link penalty. *study (MagicPost, to June 2026)*. Default: no link. If one is needed, add it after the post has had its first hour.
7. **Formats: documents first, then images, then text and video.** Document posts showed about 39% more reach and the highest engagement rate (6.6%) in the 3M-post study. Video was 5.6%. *study (AuthoredUp)*. The writer's own results decide.
8. **Hashtags are optional and don't add reach.** Following hashtags was removed in 2024. "Hashtags are a nice to have, not a need to have." *official (LinkedIn feed product lead, July 2025)*. At most two or three, only if they name the topic.
9. **Length: say it fully, then stop.** The limit is 3,000 characters. *official (help page)*. Long posts only help when people keep reading; a skip is scored. *engineering*
10. **Short paragraphs, plain words.** Most reading happens on a phone. One or two sentences per paragraph, a blank line between. *practice*
11. **Write it yourself.** LinkedIn tracks posts and comments made by automation and limits them. *official*. Readers skip text that reads generic. *practice*

## Commenting

1. **Comment where the writer's readers already are,** under posts in their area, with a real point: a fact, an example, a disagreement. *practice*
2. **Comments written by tools are hidden.** LinkedIn removes automated comments from the "Most relevant" view and may limit them to the commenter's own network. *official (Gyanda Sachdeva, VP Product)*
3. **No engagement pods.** "Our goal is to make engagement pods entirely ineffective": boosted posts are flagged and their reach limited. *official*
4. **Answer the comments on your own post,** especially in the first hours, while the post is still being shown. Popularity is refreshed within minutes. *engineering (refresh) + practice*

## When to post

- **Wednesday to Friday, about 3–8 PM in the audience's time zone,** is the best-measured default for 2026. Monday and Tuesday were lowest. Peaks moved later than 2025's working-hours pattern. *study (Buffer, 4.8M posts)*
- The writer's own best days and hours beat this default once they have a few weeks of posts.
- **Don't post again while a post is still moving.** *practice*

## What to measure

- **LinkedIn shows impressions only for the writer's own posts.** For other people's posts, compare reactions, comments and reposts with that author's usual numbers. *observed*
- **Comments and saves over reactions.** Reactions are the cheapest signal. *study (AuthoredUp) + practice*
- **Compare against the writer's own recent posts,** not against viral posts from large accounts. Average reach is now about 8–12% of followers; drops in 2025–2026 were platform-wide, not personal. *study (van der Blom, 1.8M posts)*

## Sources (checked 2026-10-07)

1. LinkedIn Engineering, "Engineering the next generation of LinkedIn's feed" (Hristo Danchev, 12 March 2026): https://www.linkedin.com/blog/engineering/feed/engineering-the-next-generation-of-linkedins-feed
2. LinkedIn Engineering, "Understanding dwell time to improve LinkedIn feed ranking" (2020): https://engineering.linkedin.com/blog/2020/understanding-feed-dwell-time
3. Firooz et al., "360Brew: a decoder-only foundation model for personalized ranking and recommendation" (LinkedIn, 2025): https://arxiv.org/abs/2501.16450
4. Tim Jurka (LinkedIn VP Engineering) on authenticity and relevance, April 2026: https://scommunity.linkedin.com/learn-explore-apply-68/linkedin-feed-update-the-focus-is-on-authenticity-relevance-8734
5. LinkedIn on automated comments and engagement pods: https://www.socialmediatoday.com/news/linkedin-limit-visibility-of-comments-made-via-automation-tools/758207/ and https://www.socialmediatoday.com/news/linkedin-outlines-more-measures-to-combat-engagement-pods/812290/
6. LinkedIn Help, post character limit: https://www.linkedin.com/help/learning/answer/a528176
7. MagicPost, links and reach (566,957 posts): https://magicpost.in/blog/linkedin-external-links-reach
8. AuthoredUp, saves and formats (3M+ posts): https://authoredup.com/newsletter/uplogic-issue-2-saved-not-seen
9. Buffer, best time to post on LinkedIn (4.8M posts): https://buffer.com/resources/best-time-to-post-on-linkedin/
10. What LinkedIn confirmed vs. what creators claim: https://media-all.in/en/blog/linkedin-360brew-ai-algorithm-explained/
11. Hashtag following removed; feed product lead quote: https://contentin.io/blog/do-hashtags-work-on-linkedin/
