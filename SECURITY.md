# Security Policy

## Supported versions

Only the latest release gets security fixes. Please check that the problem still exists there or on `main`.

## Report a vulnerability

**Do not describe a vulnerability in a public issue.**

Use [private vulnerability reporting](https://github.com/NgDotNet/packet/security/advisories/new) on GitHub. If that page is not available, open an issue that only asks for a private contact.

Please include the version and operating system, the steps to reproduce it, and what an attacker could do. Use made-up credentials in examples. We will keep you informed, and credit you when the fix is published unless you prefer otherwise.

## What matters most

- Scripts that escape the JavaScript sandbox
- Secrets leaking from the vault, or being sent to a host that is not allowed
- Imported files that run code or write outside the chosen folder
- Mock servers, webhooks, MCP or the capture proxy being reachable from other machines
- The AI assistant acting or sending secrets without approval

## Known limits

Collections and environments are stored as readable YAML files. Variables marked *secret*, OAuth 2.0 tokens and a collection's proxy and certificate passwords are encrypted outside the workspace; the key is in the system keychain, or in a file only you can read when there is no keychain. Credentials typed straight into a request are saved as written: use a secret variable or the encrypted vault instead. The `backup` folder of a converted workspace, `.env` files, cookies, and proxy and certificate passwords in the app settings are plain text.
