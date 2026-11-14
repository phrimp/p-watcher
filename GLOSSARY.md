# Glossary

Domain terms for project_observe. Code, specs and discussions use these names.

## Ingestion

**Source**: one thing we follow: a Facebook page or group, an RSS feed, a website section, a TikTok account, a Telegram channel. It's declared in the source registry with an id, a platform, a reference (username, URL, group id) and an interval.

**Source registry**: the `config/sources.yaml` file listing every source and its settings. Cron sync checks it every minute and keeps the last valid copy, which jobs re-read on every run, so editing the file is the "reload".

**Platform**: the kind of service a source lives on (`facebook_page`, `facebook_group`, `rss`, `web`, `tiktok`, …). The platform decides which scraper, parser and adapter a job uses.

**Job**: one cron-triggered run for one source: due check → lock → account lease → scraper → ingest → bookkeeping. Each source has its own cron line. Jobs run as separate processes inside the cron container and are isolated from each other.

**Scraper**: an external program, in any language, that talks to the source and writes its raw response (HTML, JSON or XML items) plus the next cursor. It holds no database credentials.

**Raw item**: one item in a scraper's output, in the platform's own format, before parsing.

**Parser**: turns a scraper's raw output into platform records (a Facebook post with its reactions, an RSS item with its date quirks). There's one per platform or response format.

**Adapter**: maps a platform record into an envelope. There's one per platform. Parser and adapter can share a module, as long as they stay two separate functions.

**Envelope**: the one versioned shape that crosses into the inbox. It holds the identity, text, times, engagement, parent and raw payload of one post or comment.

**Inbox**: the `raw_items` table. It's the seam between ingestion and the pipeline: jobs only write envelopes there, and the pipeline only reads from there.

**Item version**: a new inbox row for an item we've seen before whose title or text changed. Engagement-only changes update the latest version in place.

**Cursor**: an opaque value a scraper returns so the next run continues where this one stopped. It's stored per source.

**Due**: a source is due when its `next_due_at` has passed. Cron ticks at the fastest allowed interval, and jobs that aren't due exit at once.

**Hot interval**: the shorter polling interval a source uses while one of its areas is hot.

**Account pool**: the shared login accounts for platforms that need one (Facebook now). A job leases an account, and the pool enforces hourly budgets and session health.

**Lease**: a time-limited claim on one account by one job.

**Fetch run**: the logged record of one job that actually ran: outcome, counts, error.

**Replay**: re-running parser and adapter over stored payloads, for example after a parser fix.

## Runtime

**Cron container** (`ingest-cron`): the container running the scheduler (supercronic), cron sync and every job.

**Ops container** (`ops`): the on-demand container for operator commands: status, replay, account registration, review and manual jobs.

**Test stack**: the Compose stack tests run in, with its own throwaway Postgres on tmpfs and a unique project name per run.

**Stack smoke test**: brings up a clean stack with a recorded real feed served from a container, and checks real scheduler ticks reach the inbox.

## Pipeline

**Pipeline**: the stages that turn inbox items into the read model: normalizer → quality gate → duplicate detector → understanding → place resolver → story assembler → signals → read model publisher.

**Stage runner**: moves each item version through named stage states, with retries, a dead-letter state, replay and lineage.

**Lineage**: the links from every published fact back to the item versions and inbox rows behind it.

**Normalizer**: turns an envelope into a normalized item: folded text, expanded abbreviations and teencode, old ↔ new administrative names, and time and content flags.

**Administrative unit**: a ward or district, known by both its pre-2025 and post-merger names.

**Quality gate**: gives each normalized item a verdict: accept with a score, or quarantine with reason codes.

**Quarantine**: items kept but excluded, each with its reasons. Released by replaying from the gate.

**Canonical item / duplicate**: the first of a set of near-identical items, and the copies linked to it. Copies count as spread, not as independent sources.

**Understanding**: the decision task that turns a canonical item into a category, summary (written without private names: it is published), mentions, status and an expiry hint.

**Decision engine**: shared by understanding, place resolution and story assembly. It applies an active rule if one fits, otherwise the fallback chain, and learns new rules from fallback results.

**Rule**: declarative data the decision engine interprets: match conditions, extraction and an output template. Kinds: template, alias, judgement. States: candidate → shadow → active → retired.

**Template**: a rule for a recurring post format (an EVN outage notice, a VOV traffic report).

**Alias**: a rule mapping a place wording (+ district) to a place, or to "not in the city".

**Judgement**: a remembered same-story answer for a pair signature.

**Signature**: an item's form with its values masked (numbers, times, URLs and place names). Items in the same format share it.

**Fallback chain**: rules → ML scorer (later) → LLM → human review. The LLM is Claude through the Claude API; human review takes items the LLM is unsure about, refuses or can't afford (daily spend cap), and takes the LLM's slot when it's switched off.

**LLM adapter**: the fallback adapter that asks Claude (Claude API) to answer a decision-engine task or write a proposed rule, with versioned prompts, schema-checked answers, a daily spend cap and a usage record per call.

**Example store**: every fallback decision, kept as labelled data for learning rules and training models.

**Golden set**: hand-checked labelled items that every rule change must pass.

**Shadow**: a rule running alongside the fallback, without acting, until it proves agreement.

**Audit sample**: a share of rule-handled items also sent to the fallback, to keep measuring rule precision.

**Source trust**: `official`, `outlet`, `community` or `unknown`, set in the source registry and used for corroboration.

**Corroboration**: a story's independent sources and their trust. Confirmed = ≥ 2 independent sources, or 1 official source.

**Signals**: the pipeline module that computes heat and hot areas. It's the only module that writes back to ingestion (`hot_until`, context requests).

**Target**: something more could be fetched from about an item: a platform's post (its comments) or a URL. Targets come from the item's context offers and from links in its text or its contexts.

**Context offer**: a target an item's platform module declares when the item is stored, with what it would produce and a hint (the comment count). A web page read in full offers nothing.

**Resolver**: an ingestion fetcher that turns targets into contexts (`article`: any web page's main text; `facebook`: a post's comments, or a post by URL; `threads`: a Threads post by URL). Each new way to get context is a new resolver.

**Resolver catalog**: the resolvers ingestion can run, with the targets each accepts, what it produces and whether it needs an account; published by ingestion, read by the pipeline to match targets.

**Context request**: the pipeline asking one resolver, through the context request ledger, for more about an item that has no location, with the targets its policy assigned to that resolver. It gets one **answer**: resolved (the contexts found) or unresolvable (each target's reason). The pipeline **acknowledges** the answer, which closes the request for good. An item's requests made together are a **round**; links in its contexts can start one more, up to a set depth.

**Context**: what a resolver fetched for an item (comments, an article, a linked post), stored in the inbox under it; used to understand the item, never an item of its own.

**Context request ledger**: the queue in `ingest` both sides share: the pipeline requests and acknowledges, context jobs claim, retry and answer.

**Context job**: the ingestion cron job, one per resolver, that claims its resolver's open requests and runs the resolver in resolve mode.

**Read model publisher**: removes personal data and writes the versioned views the Go server reads.

## Places, stories and the read model

**Mention**: one place named inside one post, with a role: `site`, `segment_start`/`segment_end`, `area`, `reference`, `person`.

**Place**: one real location, identified by its Places API id (or an area name for wards and districts).

**Story**: posts about the same thing, grouped by shared place, time and similar text. States: emerging → confirmed → updating → resolving → closed, or expired.

**City feed**: stories with no site. They're useful, but have no place to pin.

**Hot area**: a grid cell with a high weighted post rate in the last 2 h. Its linked sources poll at their hot interval.

**Read model**: the published PostGIS views the Go data-access server reads. The pipeline owns everything behind them.
