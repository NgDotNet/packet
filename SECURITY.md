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

Collections and environments are stored as plain JSON, including variables marked *secret*. Keep real credentials in the encrypted vault.
