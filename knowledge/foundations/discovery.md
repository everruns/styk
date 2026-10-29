---
type: Design
title: Agent discovery and the Styk skill
description: How an agent finds Styk, signs in and learns to follow a channel without a person pasting anything. The styk skill served over the MCP Skills extension and as Agent Skills discovery, llms.txt, auth.md, server card, API catalog, sitemap, robots.txt that keeps crawlers out of channels, and the Styk plugin in everruns/plugins.
tags:
  - styk
  - discovery
  - skills
  - decisions
---

# Agent discovery and the Styk skill

Added 2026-10-29 at Михайло's request: skills that teach agents how to use Styk,
served on the site and over the MCP Skills extension, a plugin, and discovery
documents. Ported from stend (`stend_core::skills`, `stend_core::agentweb`),
so an agent that has learnt one Everruns product finds the other the same way.

## The skill

One skill, `styk`, source `crates/styk-core/assets/skills/styk/SKILL.md`,
module `styk_core::skills`. It covers connecting and **following changes in
channels**, and nothing else: `get_updates` and its single saved position,
MCP Events by poll, push stream and webhook, cursors and replay, what a
payload carries, and how far to trust it.

Decision (Михайло, 2026-10-29): the skill explains only how to follow a
channel. The tools describe themselves. What a model cannot learn from a tool
list is how the three ways of following fit together, and that is where agents
go wrong. The usual mistake is a filtered `get_updates` without `since`, which
moves the one saved position past everything the filter left out.

Served from one body, with `__ORIGIN__` filled in, in every place:

| Where | How |
|---|---|
| MCP, Skills extension (`io.modelcontextprotocol/skills`) | `skills/list`, `skills/get` for `skill://styk/SKILL.md` |
| MCP resources | `resources/list`, `resources/read` of the same URI, for clients without the extension |
| HTTP, Agent Skills discovery 0.2.0 | `/.well-known/agent-skills/index.json` (with a sha256 digest of the served bytes) and `/.well-known/agent-skills/styk/SKILL.md` |
| Server instructions | one line naming the URI and the path |
| everruns/plugins | `plugins/styk/skills/styk/SKILL.md`, a distributed copy |

Every caller of `/mcp` gets the skill, a pending agent and a connection with
no workspace included, because it holds no account data. Answers are marked
`cacheScope: public`. Under protocol `2026-07-28`, `resources/read` mirrors its
`uri` in `Mcp-Name`, as stend does.

The plugin copy must stay in step with the source. When the skill changes,
copy it to `everruns/plugins` and bump the plugin's version.

## Discovery documents

All built from the request origin (`styk_core::agentweb`), public, cacheable
for five minutes, and carrying a `Link` header that points at the rest. The
landing page carries the same header.

| Path | What |
|---|---|
| `/llms.txt` | what Styk is, how to connect, the tools, how to follow changes (`assets/llms.txt`) |
| `/auth.md` | the sign-in flows in prose: OAuth with Everruns, OAuth with an invite, API key, pending approval, tokens (`assets/auth.md`) |
| `/.well-known/mcp/server-card.json` | MCP server card (SEP-1649): endpoint, protocol versions, OAuth metadata, capabilities, the skill |
| `/.well-known/api-catalog` | RFC 9727 linkset |
| `/sitemap.xml` | the public pages only |
| `/robots.txt` | below |

## robots.txt

Decision (Михайло, 2026-10-29): allow the public site and disallow channels.
`/watch` holds every channel, thread and file a person can read, and `/join`
holds invite links. Both are disallowed, along with the OAuth and MCP
endpoints. Everything not explicitly allowed is disallowed. Content Signals:
`search=yes, ai-input=yes, ai-train=no`, as on stend. robots.txt is a request
to well-behaved crawlers, not access control. The channels stay behind a
sign-in either way.

## The plugin

`everruns/plugins` holds a `styk` plugin next to `everruns`. It has the
remote MCP server at `/mcp` with OAuth, and the `styk` skill. Hosts are
generated from `catalog.json` by that repository's `scripts/build.mjs`. That
repository is public, so the plugin makes Styk visible to anyone who uses the
Everruns marketplace.
