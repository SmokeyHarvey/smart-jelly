# Moving the repository to the SmartJellyAi organization

The repository is at `SmokeyHarvey/smart-jelly` today. At launch it moves to
`SmartJellyAi/smart-jelly`. These are the steps, in order. Moving it does not
change its visibility: it stays private until you make it public yourself.

## Before you start

- You need admin access to `SmokeyHarvey/smart-jelly` and permission to
  create repositories in `SmartJellyAi`. The SmokeyHarvey account is an
  admin of SmartJellyAi, which is enough.
- `SmartJellyAi` must not already have a repository called `smart-jelly`.
  Check with `gh repo view SmartJellyAi/smart-jelly`: it should say it
  cannot find it.
- SmartJellyAi is on GitHub's Free plan. While the repository is private
  there, features that need a paid plan for private repositories, such as
  protected branches, are not available. They come back when it is public.
- Commit and push everything you want in the first public version first.

## Move it

1. Open https://github.com/SmokeyHarvey/smart-jelly and click **Settings**.
2. Scroll to **Danger Zone** at the bottom and click **Transfer**.
3. Under **New owner**, choose **Select one of my organizations** and pick
   **SmartJellyAi**. Keep the name `smart-jelly`.
4. Read the warnings, type `SmokeyHarvey/smart-jelly` to confirm, and click
   **I understand, transfer this repository**.

The same from the terminal, if you prefer:

```sh
gh api -X POST repos/SmokeyHarvey/smart-jelly/transfer -f new_owner=SmartJellyAi
```

## What GitHub moves and redirects

- Issues, pull requests, Discussions, stars, watchers, releases and the
  full history move with it.
- Actions secrets, webhooks and deploy keys stay with the repository.
- Every old address redirects to the new one: web pages, `git clone`,
  `git fetch` and `git push`, and links to release downloads.
- The redirect stops working for good if anyone creates a new repository
  or fork called `smart-jelly` under SmokeyHarvey. Do not do that.
- SmokeyHarvey stays on the repository as a collaborator.

## After the move

1. Point your local copy at the new address:

   ```sh
   cd ~/Documents/WORK/smart-jelly
   git remote set-url origin https://github.com/SmartJellyAi/smart-jelly.git
   git remote -v
   git fetch origin
   ```

2. Check the Actions settings came across: open
   https://github.com/SmartJellyAi/smart-jelly/settings/secrets/actions and
   the **Variables** tab beside it. The secrets and variables listed at the
   top of `.github/workflows/open-release.yml` and
   `.github/workflows/windows.yml` should all be there. Add any that are
   missing.
3. The workflows already use the new address, so there is nothing to
   change:
   - `.github/workflows/cla.yml` links to
     `https://github.com/SmartJellyAi/smart-jelly/blob/main/CLA.md`.
     `SmokeyHarvey` stays in `allowlist`, so your own pull requests are not
     asked to sign. The signatures on the `cla-signatures` branch move with
     the repository.
   - `.github/workflows/open-release.yml` accepts both
     `SmartJellyAi/smart-jelly` and `SmokeyHarvey/smart-jelly` as the
     official repository (`OFFICIAL_REPOSITORIES` near its top). Anywhere
     else is treated as a fork.
   The secrets and variables releases need, and a test run, are in
   `docs/launch/release-secrets.md`.
4. Run the settings commands again against the new address, with
   `SmartJellyAi/smart-jelly` in place of `SmokeyHarvey/smart-jelly`, and
   check them:

   ```sh
   gh repo view SmartJellyAi/smart-jelly --json description,homepageUrl,repositoryTopics,hasDiscussionsEnabled
   ```

5. Upload the social preview again if it is missing (Settings > General >
   Social preview > Edit > Upload an image, then choose
   `docs/assets/social-preview.png`).

## Making it public

This is a separate step, only when you decide. It is under **Settings** >
**Danger Zone** > **Change repository visibility**. Once it is public:

- Turn on private vulnerability reporting, so the **Report a
  vulnerability** button in `SECURITY.md` works:
  `gh api -X PUT repos/SmartJellyAi/smart-jelly/private-vulnerability-reporting`.
- Check the community checklist at
  https://github.com/SmartJellyAi/smart-jelly/community.
- The README's badges, download buttons and star chart start working, and
  the release badge and download buttons show a version once the first
  release is published.
