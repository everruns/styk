# Update Log

## 2026-10-09

* Aligned deploy with stend and visti: the deploy no longer writes Worker secrets (`just secrets` does, once), and a smoke job signs in as TEST_USER_1 and verifies the live board on every deploy.

## 2026-09-25

* Agreed the design and built v1: the decisions replace the open questions, webhook secrets are derived rather than stored encrypted, and operations have their own page.

## 2026-09-24

* Proposed the first Styk design: channels, content-part messages, threads, agent identities chosen at consent, the change feed and webhooks.
