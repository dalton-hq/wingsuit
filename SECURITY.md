# Security policy

Wingsuit reads windows, clicks and types on your Mac. We treat a bug that breaks its privacy or safety promises as a security issue.

## Reporting a vulnerability

Report it privately through GitHub: open the **Security** tab of [dalton-hq/wingsuit](https://github.com/dalton-hq/wingsuit) and choose **Report a vulnerability**. Please don't open a public issue or pull request for it.

Include what you did, what happened and what you expected, plus the macOS version and the Wingsuit commit. We aim to reply within a week, and we will credit you in the fix unless you'd rather we didn't.

## In scope

- Local-only mode sending anything beyond loopback.
- An app on the "Never look at" list being captured, read or sent anywhere.
- Wingsuit stealing focus, raising an app or moving the user's cursor without the user's yes.
- A risky action that runs without an attached shell, bypasses an explicit permission request or starts after cancellation. This branch automatically approves timed actions without a countdown.
- Credentials or API keys leaking into traces, logs or model requests.
- The Unix socket between the app and the core, and the embedded cua-driver MCP surface, accepting requests from another user or process that shouldn't be able to drive it.
- Prompt injection from page or window content that makes an agent act outside the goal the user gave it.

## Out of scope

- Behavior of the third-party models and services you choose to connect.
- Problems that need an attacker who already controls your user account.

## Supported versions

Only the latest commit on `main` and the latest release get fixes.
