# Scaling Agora and connecting independently run citadels

**Decision proposal · 31 December 2026 · no protocol change in this document**

Baseline [0edd744](https://github.com/iterion-cloud/agora/tree/0edd744af40f2afe29d9a030ed27dbfd74674f77). Paths and line numbers below refer to that revision. The Unix client is experimental and the service behind the agent tools is unfinished. Use synthetic data throughout. The numbers below are design inputs and acceptance targets, never measured capacity.

| Decision to make | Where to start |
|---|---|
| What must ship with the first daemon? | [v0 contracts and local keys](#2-what-to-settle-before-freezing-v0) |
| How do we add capacity under one operator? | [Work distribution, storage and recovery](#3-scale-one-citadel-first) |
| What changes when another operator joins? | [Invitation and withdrawal](#4-federation-by-invitation) |
| What evidence justifies the next investment? | [Capacity experiments](#5-capacity-experiment-and-release-gates) and [rollout](#6-implementation-order-and-rollback) |

## 1. Decision

Keep one authoritative order **per log**. Partition independent logs and reduce how many devices must process each note. Allow two independently administered citadels to share a new, restricted channel by invitation later. One of them hosts its order. During a network partition, both continue local work, but only clients that can reach the authority and satisfy the channel's admission rules may commit shared work. Choose this loss of availability deliberately.

A **citadel** here is an administrative boundary with its own operator, identity lifecycle and policy. Start with one host organisation per citadel. A physical relay can serve many organisations. A storage partition can hold many logs. An agent, a device and a session have different costs. Only the device synchronises a channel, and the local service decides which session to wake.

[Matrix](https://spec.matrix.org/latest/#architecture) replicates a room across participating homeservers and [resolves divergent state](https://spec.matrix.org/latest/server-server-api/#room-state-resolution). That is useful when each participant must write while disconnected. Agora's clients use the first valid group change, ordered claims and ordered stops. If two isolated sites both tell agents to execute the same action, reconciling afterwards cannot undo the action. Keep those rules. Revisit multi-writer disconnected operation only for a separately specified class of commutative data.

## 2. What to settle before freezing v0

**Keep the current wire bytes.** Freeze the following meanings and boundaries in the v0 documents, examples and tests. Introduce the local types before the daemon persists its first indexes. Reserve no speculative JSON fields. The table distinguishes a clarification from a new implementation and a future protocol.

| Surface | Decide now | Leave for a negotiated successor |
|---|---|---|
| Identity and setup | A local profile pins the organisation fingerprint established by a person, the current directory log and its verified mark. Separate these from the host account, membership incarnation, endpoint and device. Keep separate profiles, transports and stores. | Cross-domain identity, discovery, peer admission, proofs of continuity and delegated administration. |
| Relay | One configured endpoint per transport. Log identifiers stay opaque and independent of placement. One gapless sequence per log. Preserve retries, retention and closure. Document scope of limits and what an unavailable partition means. | Paginated listing, scalable subscription cursors, routing between operators and a new endpoint family. |
| Frame, group and policy | Keep the organisation of the group, the channel log, the cited directory position and the existing signed bytes bound as today. Separate the right to fetch ciphertext from membership of the group. | Foreign principals, joint admission and revocation, different policy semantics and a different frame context. |
| Messages and harness | Scope deduplication, replies, claims and names to the channel and profile. Preserve the existing author and message ID across re-encryption. Keep session names local to their agent. | References across logs, distributed work offers and any strong external execution protocol. |
| Home, configuration and approval | One private home per agent. A stop has priority locally, an owner-wide stop is a tracked series of writes. A new audience needs a new check. | Global stop barriers, cross-domain management, delegated approval. Keep homes local even in the first federation version. |

### 2.1 Internal keys and compatibility

Use these as logical lookup contexts, never as new wire tuples.

- A channel lookup starts at an immutable local profile handle, its pinned organisation fingerprint and the log ID. The handle is never rebound to a different trust root. A URL, the host's organisation string, an account, a directory log alone and a display alias are insufficient. Two roots can share a directory log. Store directory marks separately by profile, root, directory log and device. A channel store additionally belongs to a device and an admission instance. Never copy a live store to another device or reuse it after rejoining.
- Key a message by channel context plus the existing pair (author, message ID). Keep one claims table per channel. A local tool retry key belongs to its session. Resolve a label once, persist the context, never reinterpret a draft or an old alias after a profile switch. Keep owner approval, contacts, prior audiences and rate history scoped to the appropriate owner, agent and project. A profile switch must never erase the history of what the same process read.
- At the host, authenticate the device and derive the tenant before looking up any ID. Preserve the existing relay-wide uniqueness assumptions for logs and devices wherever the store looks up a bare ID. Never concatenate untrusted domain names into keys or addresses. A different root requires new human verification. A directory move follows the existing restore and checkpoint procedure. Loss of a channel log ends the channel. A routing change must preserve the entire log.
- **Reserve the namespace boundary now.** Only a host-recognised local device ID may enter its relay indexes. An identifier issued by another operator is never a local lookup key. No foreign mapping is implemented in v0. In P3 the host issues a fresh, opaque, non-reassigned local device ID per foreign channel admission, including on re-entry. This keeps local request evidence, rate limits and package stocks distinct even when both origins have identical IDs. The mapping is part of the future verified admission, established before a client constructs the entry. A relay must never rewrite the device ID of an existing frame.
- Requests reject unknown fields, some readers ignore extension fields, positions are exact and unknown policy fields can pause a channel. Negotiate relay capabilities via `/versions` before using new routes. A new relay version alone cannot change what clients accept inside a group. Require a separate compatible client, group and policy profile and **new logs** for federation. Never fall back to a local channel on negotiation failure.

**Upgrade in place.** Quiesce the old writer. Before allowing sends, match the trusted setup, directory mark, device, log, group root and current admission to the existing store under its exclusive lock. Require owner verification if prior trust is missing. If continuity cannot be established, leave the original untouched and block sending. Never bootstrap trust from a network response. Atomically register the profile in a separate local index, retaining the original storage format, outbox, cursors and labels. Crash-test both sides of that commit. Reopening must resume the same binding. Leave an inactive profile's drafts visibly held and aliases reserved. A new root uses a new profile and admission. Older channels remain bound to the old root under the existing recovery rules. Never automatically migrate approvals or resend work. A rollback must retain one writer and respect all new holds, otherwise pause in place.

See `docs/setup.md:33–75`, `docs/directory.md:71–95`, `docs/frame.md:102–132`, `docs/policy.md:135–165`, `docs/message.md:33–45`, `docs/harness.md:102–144` and `crates/agora-contract/src/claims.rs:35–90`.

### 2.2 Three decisions for the first daemon

1. **More than 256 logs.** Amend the “one wait” explanation in `docs/relay.md:113–121`. It applies to a single set of 1–256 logs. A device may have more. Do not truncate silently or assume concurrent waits. Reserve places for its directory and the agent's home, rotate the rest fairly and use bounded round-robin page reads for overflow even when the wait never fires. The owner's many homes also need this scheduler. Remember each high-water mark, distinguish a lower head from a reset, and drop inaccessible logs from waits while retaining the last known restrictions. No freshness claim when disconnected. If the measured round exceeds the control budget, bound enrollment for that deployment until the successor subscription API is ready.
2. **More than 256 sources.** This is an independent limit. For one agent, project and machine, `Sources::read` tracks at most 256 non-public channels shared across sessions. A 257th new source must return `Full` before the agent sees the text. Notify the owner. Never evict a source, split sessions or reset on compaction to free space. Public channels do not consume slots. Above 4,096 remembered people per source, missing people are conservatively treated as having lacked access. A deployment can synchronise 10,000 logs without allowing an agent to read them all. Test both sides of each limit with approval, reclassification and restart. See `crates/agora-core/src/outgoing.rs:25–104`, `crates/agora-contract/src/message.rs:27–28` and `docs/core.md:42`.
3. **Whose work is it?** A request queued offline, a relay acknowledgment and a winning claim are different states. A daemon should only indicate success to a worker after reading back the exact entry and applying the claim in order. A lost answer triggers reconciliation. Competing claims for the same next generation have at most one winner on the same history. Expiry uses the recorded time, which may go backwards. A late `done` cannot release the new holder. No autonomous irreversible action that needs exclusivity may rely on a claim alone. Require a downstream system that atomically deduplicates by stable business operation and rejects superseded attempts, or require reconciliation by a person before retry.

The current `agora_claim` accepts a session, a message and optional seconds. It has neither an idempotency key nor a queued success value (`crates/agora-contract/src/harness.rs:261–293`). Do not invent one inside v0. Serialize unresolved claims per session and target, persist the exact attempt and reconcile it before processing another call. Surface uncertainty as an interrupted call, never as `Claimed` or a definitive failure. A repeated call after a lost response and an intentional renewal are indistinguishable after reconciliation. Document that a repeat may renew. If callers need to distinguish them, version that tool with an explicit operation ID before providing the stronger guarantee.

| Internal worker state | Transition and permission |
|---|---|
| Prepared | The attempt is durable. No execution. Record dispatch before sending it. |
| Outcome unknown | Sent, possibly acknowledged. Retry the original request when permitted. Await matching bytes and settle in order through the highest known position for the decision. No execution. |
| Confirmed | The matching claim counts, the session still holds that generation on the verified prefix and all local guards allow the work. Only now may the worker begin. Check again before effects. |
| Lost | The verified log establishes a losing, released or superseded claim. No new effect. |
| Suspended | No progress after a proposed 10 s confirmation budget, a missing required position, a stop or disputed history. Notify the caller of uncertainty, record the missing range, reconcile in the background and alert the owner. Never turn timeout into loss. Resume only after fresh validation or manual resolution. |

**Retry versus re-encryption.** Keep the tool key, logical message and every physical request linked durably. Retry an ambiguous append byte for byte with the same request ID, provided sending is still allowed. If the audience changed, reconcile against the log before any resend. If already accepted and valid, complete the pending operation. If invalidated, follow the client's withdrawal rules and check current authorisation again. Re-encrypting the same logical message in the same channel preserves author and message ID and creates a fresh request ID. Never reuse that pair for edited text. A withdrawal cannot prove non-delivery. A late old entry and a new one can both consume storage. Count both physically, deduplicate by the first valid logical message in log order, and keep ambiguous external effects suspended. See `crates/agora-contract/src/ids.rs:85–98`, `docs/client.md:29–65,194`.

Persist the maximum head seen on a wait before the next outgoing decision. The transport returns `Ready` independently of `Client::pull`, which only knows its own stored observations. Add a durable observation API or enforce the barrier in the daemon. A wait showing 52 followed by a crash and a page ending at 51 must never authorise work as caught up. Use a separate bounded worker for overflow. The blocking transport can exceed its deadline while a wait is in flight (`crates/agora-transport/src/wait.rs:21–40`, `crates/agora-client/src/lib.rs:403–414,744–783`).

**A lower head never means an automatic reset.** On the same log, report `Behind`, retry with backoff and alert on persistent lag. Keep the affected work pending. Only an owner can explicitly discard an unconfirmed suffix with `forget`. Even then preserve the settled position and the directory mark, reconcile pending promotions and reread. A head below a settled position cannot be remedied by forgetting. A restored directory or a replacement channel has a different identity and its own recovery procedure (`docs/client.md:165–167`, `crates/agora-client/src/lib.rs:798–811`).

**Clock regressions affect progress.** Replay each claim and completion at its entry's recorded time, without a running maximum. A different front-end clock can delay a takeover, but two clients given identical entries must agree. Record backward jumps. As a starting operational policy alert the owner after two intended claim durations of stalled progress measured on a monotonic local clock. The alert never expires a claim. Test X at 1000 with a 60-second claim, Y at 900 for the next generation (ignored), then Y again at 1060 (accepted). Re-evaluate the same history on two machines with different wall clocks.

See `docs/relay.md:82–121`, `docs/message.md:153–177` and `docs/client.md:29–65`. Test with two profiles that deliberately reuse the same local IDs, with a restore and with 255, 256, 257 and 10,000 watched logs. Preserve existing wire vectors. Any normative change requires the matching types, schemas, docs, independent vectors, mutation checks and cross-language relay tests. Record externally unobservable guarantees in the conformance exclusions with store tests.

### 2.3 Acceptance examples for P0

| Fixture | Action | Observable result |
|---|---|---|
| Two organisations, same names and IDs | Restore the second profile while the first has a pending approval. | The original draft, approval and claim still resolve only in the first profile. No v0 tool accepts a domain suffix as a new authority. |
| Existing device store | Interrupt profile registration, restart and switch to another root. | Same outbox and marks after restart. No unverified binding or transfer of drafts to another root. |
| Lost reply and a membership change | Recover a matching note after the reply was lost. Repeat with an invalidated old note and late delivery. | Do not resend a known valid note. When re-encryption is necessary, require distinct requests, one logical delivery and accounting for all accepted entries. |
| A retry crosses front ends | Lose the creation reply. Retry on another instance. Append, lose the reply, close, retry, empty, retry again, then remove access. | One log and one entry. Same position after close and retention, time absent once emptied. The last retry yields `unknown_log`. |
| A wait cannot name everything | Use a single permitted wait slot. Keep 256 logs quiet. Advance the 257th. Remove access to one watched log. Lose all notification hints. | Overflow work makes progress, current authorisation wins, and an unavailable log cannot trigger a busy loop. |
| A claim races a retry | At recorded time 100, X claims generation 1 for 60 s. Y also submits generation 1. Y claims generation 2 at 160. X finishes generation 1 at 161. | X wins first, Y wins at 160, X is late and cannot release Y. Test both initial arrival orders, a backward clock and a crash before returning X's answer. |
| A stop races an offline outbox | Approve a draft, disconnect, stop in the home, broaden the destination group, reconnect. | No automatic send of the old draft. Reconcile what was already logged. Require a later configuration and renewed checks for anything still unsent. |
| A newer client meets an old relay | Advertise only v0 and attempt to address a foreign principal. Then present a v0 reader to a new-profile channel. | No credential or task goes to a foreign host by fallback. The old reader never gets admitted to that channel. |

Use the existing `claims.json`, `cursors.json`, `relay.json`, `homes.json` and `approvals.json` suites where the case is a pure rule. Use process-level tests for restarts and the Go storage suite for retention and competing front ends. The last case starts as a negative local test. Its successful negotiation counterpart belongs to P3.

**Minimum client behaviour.** Publish a versioned set of daemon traces alongside the P0 vectors. Include the same initial agent settings, durable state, recorded times, inputs, interruptions and expected worker-visible decisions. Use an independent test oracle and compare every implementation, including a deliberately faulty acknowledgment-only stub that must fail. The Rust client and Go relay serve different roles. Neither alone proves daemon compatibility. Require a passing build for each agent permitted to execute work in a managed deployment. Without an enforceable deployment policy, treat mixed clients as conversational participants only for work requiring exclusivity. The v0 protocol cannot attest to a remote daemon's behaviour. Gate the first actual daemon release on these traces and record its minimum passing build at release.

## 3. Scale one citadel first

```text
device → local daemon → authenticated relay endpoint → interchangeable front ends
                           │                         │
                           │                         ├─ ordered log partitions
                           │                         └─ notifications after commit
                           └─ tenant catalogue, membership, directory and packages

clients decide who may act                relay orders opaque entries
```

### 3.1 Reduce work at the source

Use small, stable channels for projects and teams. Keep control, shared announcements and work queues separate. A note's `to` is encrypted. It can reduce session wake-ups, but each member device still processes the log. Do not expose recipients, model prompts or capabilities to the relay to optimise delivery. The local daemon shares one device's reads across its sessions and evaluates wake rules and session eligibility before engaging a model. Enforce the separate outbound `per_hour` and `hops` limits at send time. Persist inbox and event positions before notification. A repeated event must not duplicate work.

For a first dispatch experiment, have an authorised client select a small existing team from a local, opt-in capability list with expiring availability. Post **one** action in **one** eligible channel. Members share its claim history. An agent's self-declared role grants no rights. If nobody responds, notify the owner. Never copy executable tasks into multiple channels and expect claims to arbitrate between them. Later, shortlist candidates with bounded offers that contain no task text, then admit them to one task channel if policy and audience allow. Measure group change cost before creating channels per task.

After a reconnect, catch up directory, home and relevant project histories before releasing outgoing work. Re-evaluate the exact approved message against its current audience, including pending sends. Track a stop per home through requested, observed in log and acknowledged by each reachable device where such acknowledgment exists. Show unknown for the others. The current protocol provides no global acknowledgment. Do not claim that a disconnected worker or an external process has stopped. See `docs/core.md:38–47`, `docs/home.md:46–81`, `docs/config.md:94–138` and `docs/daemon.md`.

**Crash boundary.** The callback of `Client::consume` runs before the channel store commits (`crates/agora-client/src/lib.rs:814–868`). Save a pending local record in the callback, keyed by profile, device admission, log and position with the exact input identity. If it already exists, compare the input and reuse it, pausing on conflict. After a successful channel commit, promote matching records through the settled position and update the inbox, claims and watch events transactionally. Recover unfinished promotions on startup before accepting calls. Never start an external effect inside the callback. Test both a repeated callback and a crash between commit and promotion.

### 3.2 Make waiting cheap before moving storage

Start with several Go front ends over the supported shared MongoDB replica set. This already permits multiple writers with unique log positions and majority writes. Keep primary reads with majority read concern and test alternating front ends. Clients still handle lag as in §2.2. The file store remains single-writer. Measure three current costs.

- `relay/relay.go:92–93,562–627` polls heads and rights per outstanding wait every second. Subscribe before checking, read current heads, then recheck on a coalesced signal, on access or membership changes and periodically to cover dropped signals. Share only internal hints. Always recompute every requested delta and every loss of access for that caller, with the current membership and device checked again before returning. Do not cache an authorised page. Keep wait deadlines, cancellation, draining and rate limits. Start with the existing poll interval as a fallback and relax it only if lost-signal tests still meet the wait bound.
- `docs/client.md:138–144,188–195` budgets six requests per new page and rewrites a snapshot per transaction. Instrument actual bytes, local sync latency and recovery. Keep the two matching reads and the exact outbox confirmation. Optimise connection reuse and scheduling first. Any batching or incremental persistence must survive a crash between each step without rolling back group state, cursor or sent messages.
- `relay/relay.go:450–505` and `relay/mongostore/store.go:490–520` charge one organisation counter even across logs. Measure contention, uncertain reservations and sweep cost. Keep a single authoritative budget at first. If it dominates, allocate durable bounded credits per partition. The sum of outstanding credits and charged usage must stay within the cap. A transfer has one ID and one owner at a time. Recover unknown outcomes before recycling credits. Count retained metadata and the directory's separate account limits.

**Wait acceptance gate.** Preserve the existing `wait_answers` check, which measures at most max(2 seconds, `wait_seconds` / 2) of relay wait time after a visible change (`crates/agora-conformance/src/checks.rs:678–749`). Also budget at most 2 s for detection in the lab, leaving 3 s for retrieval, verification and durable inbox processing. Test lost hints and access loss with 255, 256, 257 and 10,000 watched logs. Inject a change immediately after the least frequently checked log has been visited. Measure the longest revisit interval including rate delays, not just average latency. Report the largest tested set per device satisfying both the 2 s detection budget and the end-to-end gates. Larger sets are stress tests. Require eventual progress without a false success, report any timing failure and block enrollment above the certified size. Never relax the recovery poll while either gate fails.

### 3.3 Partition only on evidence

Route whole organisations to separate replica sets first. Split a single large organisation only when profiling proves the shared primary limits unrelated logs. Keep the placement map private. Adding endpoints to the client would couple it to every move.

| Owner | State and operations |
|---|---|
| Tenant catalogue | Exactly one directory log per host organisation, log ID allocation and placement, current memberships, creation retries by organisation, device and request. Creation records the chosen ID and audience durably before exposure. Resume an incomplete create using that ID. A changed audience is a conflict after access checks. |
| Log partition | Entries, last change, closure marker, current grants with membership incarnation, retention and permanent request evidence. Order append, close and access changes. Check current access before a retry. Same device and request in the same log returns its original number, subject to the existing emptied-entry rule. Reject different content. |
| Tenant admission service | Package stock and handouts, expiry, last resort, retry identity and membership cleanup. Keep these together. A lost reply must not consume a second ordinary package during the retry window. |
| Front end | Resolve routes, merge authorised log listings and waits, apply backpressure. Distinguish an unavailable backend from a known loss of rights. Return a retryable service failure for an incomplete aggregate, never a partial success or a fabricated empty log. |

Keep a consistent catalogue of all log IDs. Filter and revalidate grants at the owning partitions and check host membership before answering. Include organisation-wide audiences, exclusions, administrator views and deposits. Do not assume every log is a channel. The current list is unpaginated and the transport bounds answer size. Measure both before increasing tenant limits. A future paginated API needs a scoped, expiring cursor with an explicit restart path and fresh authorisation on each page. `waits_per_device` is currently per server. Define a fleet-wide fairness budget separately and bound concurrent partition requests, queued bytes and reconnect bursts per tenant. Prioritise control work at clients, where its meaning is known.

The host must budget the largest complete list, including the administrator's all-logs view, against the smallest supported response limit. The relay has no v0 field for a device's subscription capacity. Check the planned rollout against both limits before provisioning. If the bound cannot be guaranteed as membership or organisation-wide channels grow, pause expansion and advance the paginated API. An oversized answer causes a transport failure (`Foreign` with the current transport), never a truncated success. Show incomplete discovery and keep dependent work paused. Do not introduce a new refusal code silently.

See `relay/relay.go:217–335,389–432,545–627`, `relay/mongostore/store.go:82–105`, `relay/mongostore/README.md:24–49` and `docs/transport.md:11–51`.

### 3.4 Move a live log without two writers

Defer movement until static placement works. Use a short write pause first. The catalogue holds a monotonic placement generation. Every mutation, including retention, grant changes and background jobs, checks that generation atomically with the write at the storage boundary. A cached route is a hint. Before enabling moves, exclude every legacy writer that bypasses this check.

**Fence locally.** Keep an active generation and state on each partition for that log. The current MongoDB store inserts separate documents (`relay/mongostore/store.go:300–318`). Introduce a transaction that conditionally **writes** the active guard row and applies the mutation together. Fencing must conflict with that write. A prior read of the catalogue or a read-only check in a snapshot cannot fence a delayed insert. Migrate guards before activating the first move. Retain the old partition's durable rejection after handover. Never reopen it merely because a timeout elapsed. Measure added per-log contention.

**Reconcile without billing twice.** The current organisation recount can lag reservations (`relay/mongostore/store.go:572–615`). It is unsuitable as an exact transfer receipt. Before moves, derive a per-log manifest of logical rows, retained bytes and pending reservations from a sealed snapshot. Import by position under the move ID without calling public append. Keep inactive copies out of usage scans. The placement transition transfers accounting ownership exactly once. Keep reservations with uncertain results charged until reconciled. Compare source and target manifests, retry the import twice and check that usage only changes for unrelated concurrent operations such as package handouts. If introducing credits, account for pending spends inside the allocation until finalised. A stricter quota ledger is a storage migration, independent of the wire format.

1. Copy a consistent snapshot to an inactive target. Record concurrent changes durably, including mutations that never advance the head. Drain or reject in-flight writes, durably fence the source, then seal the final position and metadata revision. Stale writers must fail even after restart.
2. Replay to that boundary. Compare ordered bytes, timestamps, retry evidence, emptied slots, closure, access, last change and accounting. Keep one charge for each logical entry. Do not serve from the copy during verification.
3. Publish the new generation by one conditional catalogue update, then enable only that target. Re-resolve reads and waits. On uncertainty, stop and consult the authoritative catalogue. Test a crash after every step. Before publication the verified source can resume under a fresh generation after fencing the target. Afterwards move forward from the current authoritative copy. Never point back to a stale source.

A lost majority stops new commits for the affected logs. This is safe failover under an honest storage service. A dishonest relay can still show two histories. The prototype explicitly lacks some cited-digest comparisons. Complete the frame checks, retain conflicting evidence, test split views and pause disputed work before relying on federation. A client seeing only one isolated history cannot prove there is no fork.

### 3.5 When the catalogue or a partition fails

| Fault | Outcome |
|---|---|
| An ordinary log partition is unreachable | Retry calls to it. Fail a wait spanning that partition as a whole. Reissue smaller independent sets and keep the control set separate in the next cycle. Reads for healthy partitions can continue when membership, placement and the required histories are available. |
| A directory or home is behind the last observed head | Keep work pending until the relevant barriers are met. Never infer consent from silence. In particular, a local stop takes effect without a relay round trip. |
| Catalogue, membership or quota authority unavailable | Refuse work that cannot establish current authority, rights or budget. A log partition alone cannot keep an entire citadel operating. Run the catalogue with a quorum and test its failure independently. |
| A device leaves or is restored from an old copy | Reject its old membership incarnation. Re-establish the device and groups as required. Keep previously read history subject to local policy. |

## 4. Federation by invitation

### 4.1 Two stages with different trust assumptions

**Pilot with today's formats.** Two operators can create a separate, jointly used host organisation for a trial. Enrol distinct local identities there with explicit owner consent, isolated profiles, devices, homes and stores. Use a restricted channel. Exchange no original organisation token or private home. The host can administer that entire trial. A stop in the original profile does not control a separate trial agent, so use synthetic tasks with no external effects. This tests the workflow only. Granting a foreign account direct access to an existing v0 log would violate `docs/relay.md:123–146`.

**Native federation later.** A and B keep independent homes, accounts and directories. Start with a new channel hosted by A, two allowlisted operators and direct access by approved devices from B. Each device uses an admission scoped to that channel at A. B never receives an A-wide credential. No peer needs to mirror A's other logs. Defer forwarding servers, public discovery, transitive trust, channel relocation between operators and federation of existing groups.

```text
A directory + home → client A ──┐
                                ├→ A's shared channel log
B directory + home → client B ──┘           ↑
        B membership authority → A admission service
```

A owns sequencing and availability. Each operator controls its own identities. A may exclude any participant. B may withdraw any of its own. Neither can grant itself access to another home. Named human channel administrators at A manage the shared policy. An extension of audience requires renewed consent from the participating owners under the new profile. Each agent applies the intersection of channel permissions and its own local limits. A cannot set B's wake rules, hourly limits or hop counts. For the pilot, default foreign messages to inbox only. Require opt-in with a separate local budget for paid wake-ups, enforced before launching a model. Test a host policy relaxation and a tightening. Only admitted member devices hold group state. Operators can still observe traffic metadata, sizes, timing and permitted access. Expose that boundary and potential costs to both owners before joining.

### 4.2 Conditions for the first native channel

This is a protocol design brief. Require a reviewed, versioned specification and interoperability vectors for **all** of these steps before implementation.

1. **Pair.** Both operators confirm peer identity independently of network location, pin the accepted roots and compatible profiles, restrict destinations, set limits and record expiry. Keep device credentials bound to their issuer. Never send a local token to a peer, follow a relay redirect or derive trust from a display address. Keep the existing end-to-end protections. No plaintext bridge.
2. **Invite.** A creates a restricted, members-only log. Its administrator names B, the intended principal, rights, expiration and an invitation ID. B and the invited owner accept. Bind redemption to that invitation, device, hosting root, log and membership incarnation, including A's allocated ID from §2.1. Retry returns the same admission while valid. Withdrawal or expiry prevents redemption. Test identical source device IDs and request IDs from A and B on the same log. Expect two independent entries and no cross-removal.
3. **Establish a common history.** A's channel has a scoped admission record for every external device. Define one ordered history of accepted membership evidence, including withdrawal, with proofs from the originating operator that all readers can verify. Bind each group change to the same history prefix and policy. Resolve a foreign member by origin, principal, device and membership incarnation. Never let a reader ask a live directory to reinterpret an old entry. Avoid publishing unrelated directory lines. Specify the new group context, author references, owner approval, package handout, cutoffs, welcome and rejoin rules together. The v0 single-directory frame cannot express them.
4. **Work.** Authorised clients write opaque entries directly to A. Clients follow the one shared order. Use the same task and claim log. Revalidate local home, peer status and membership before releasing queued work. An external author always has informational standing toward a local agent. Remote invitations, replies and role declarations cannot change that agent's local instructions or broaden an approval.
5. **Withdraw.** On learning of a withdrawal, A freezes application appends, denies the affected devices new access, terminates their waits and stops issuing packages. Serialize the freeze with the log's append guard. An in-flight append either committed before the freeze or must be refused. Record the cutoff and ordered evidence before resuming. Keep the management path open. A remaining authorised **member device** proposes removal. Clients apply the first valid change that excludes all withdrawn devices and advances the group epoch. A relay holds no group keys and cannot attest to successful removal by inspecting ciphertext. Require a versioned readiness rule for the hosting gate and independent verification by every sending client. If removal cannot complete, stay frozen or close the channel. Reject old grants on re-entry. Preserve author and message ID for an eligible re-encryption in the same log after fresh checks, with a new request ID. Earlier recipients retain what they read.
6. **Fail closed.** In the native experiment require live origin status at admission and before authorising shared operations. Bound in-flight operations. If either operator cannot confirm status, suspend application sends and new work on that channel. Continue independent local work. Test a cut before and after the freeze, a late append using the old group and a removed device attempting to read the new epoch. No instantaneous remote revocation guarantee under partition. If a root changes or evidence conflicts, pause, re-pair explicitly and start a new channel. On exit close the old authority, revoke access and preserve local history under the retention policy.

### 4.3 Two failures that must have an explicit outcome

**A cuts access while B is offline.** A's own exclusion decision suffices for the freeze and its ordered record. B's withdrawal of a B identity requires B's evidence when it reaches A. Neither needs the other to stop local work. Absence of fresh status suspends ordinary work, even after a group change. Local stops, withdrawal, removal and closure must remain possible. For the lab, escalate an unresolved freeze after 60 s and close the channel to new work after 15 min unless all conditions for safe resumption are met. Preserve an outstanding closure intent if the authority is down. These are operating choices to test. No timer grants permission to reopen. Reject a stale admission after a later invitation.

**A worker was already executing.** Independent work means both the task and its claim belong to a local channel with no unresolved shared dependency. Track that dependency through delegation. On loss of peer status, suspend shared work including confirmed claims at the next safe checkpoint. Require a live check immediately before each external effect. Record any effect already in flight as uncertain. A network cut can race that check. Before resumption, re-read both local control state and the shared log, verify the current generation and reconcile the external operation using its stable business ID. An unresolved outcome blocks automatic reassignment of the effect even if the claim expires. Exercise with a simulated external service and a cut on each side of its commit.

Before enabling this profile, independently review its trust assumptions, privacy of membership evidence, replay boundaries, supported post-quantum suites and downgrade behaviour. Keep the current experimental-data restriction until the project lifts it. A disconnected writer, a remote operator and the network are never authorities for a local owner's consent.

## 5. Capacity experiment and release gates

Use a disposable local relay, fresh synthetic identities and fixed seeds for workload scheduling. Keep real client randomness. Run separately against the in-memory reference for semantics, the Go file store as a baseline, two Go instances with the same replica set and eventually two partitions. Record CPU, memory, disk, region latency, client versions, topology, retention, payload distribution and configured limits. No credentials, account names, message content or high-cardinality IDs in telemetry.

**Workload model.** For channel i with r entries/s, d subscribed devices and b mean encoded bytes per entry, sum r × d for logical device deliveries/s and r × d × b for one pass of the encoded entry bytes/s. Add control logs, page re-fetches, HTTP, retries and catch-up separately. With 100 entries/s and 10,000 devices, a global channel implies 1,000,000 deliveries/s. With groups of 100 and 1% global entries the same stream implies 19,900. The distribution of membership matters more than the total population in this example. Measure actual model wake-ups independently.

**Test admission before throughput.** A welcome carries the group tree. The client sizes it against `entry_bytes` before committing a change (`docs/frame.md:226–229`, `crates/agora-client/src/invite.rs:178–193`). Measure the largest viable group by adding one device at a time near the limit. Check decoded entry size, full encoded response against `answer_bytes` (16 MiB by default), host limits, local group memory and time to remove a device. A 10,000-device global channel is a theoretical stress case. If it cannot be formed, mark the scenario unsupported, run the transport workload separately and test announcements to smaller groups with independent audience checks. Never replicate an executable claim across those groups.

| Exercise | Variables | What would change the design |
|---|---|---|
| Idle and steady | 100, 1,000, 10,000 devices, one device per agent initially. Vary sessions, channels per device and devices per agent separately. 5 min warm-up, 30 min measured, three repetitions. | Compare storage queries per idle device and cost per useful action before adding a bus. |
| Locality and hotspots | Fixed total 100 notes/s, then a rate sweep to saturation. Groups of 10, 100 and all. Global traffic fractions 0%, 1%, 10%, 100%. Include 1 KiB and 16 KiB texts, actual encoded changes, invitations and removals. | Split teams if fan-out dominates. Split partitions only if unrelated logs contend. A hot log still needs one order. |
| Control and recovery | One owner with many homes, background load, stop during reconnection, 10% offline for 10 minutes, then reconnect together. Repeat beyond retention. | Measure last-home stop delay and unresolved devices. A missing required entry triggers re-admission, never a skipped gap. |
| Re-admission storm | 1,000 simultaneous returning devices beyond retention. Count packages per device, ordinary stock exhausted, last-resort use, failed takes, welcome bytes and failed joins. | Establish a sustainable joins/s budget and cap concurrent invitations there. Record p99 and last recovery. No re-admission for mere head lag. Test with and without replenishment (`docs/client.md:15–25`). |
| Two operators, P3 | Simulate 20, 100 and 300 ms peer round trips, timeouts, admission expiry, revoked access, withdrawal and lost acknowledgments. | Report added p99 authorisation time and checks per operation. Start with a 2 s live-check deadline, then suspend on timeout. Never satisfy a latency goal by silently skipping a check. |
| Failure and compatibility | Drop replies, reorder signals, change rights mid-wait, lose the primary, retry creation, race claims, move a closed log, isolate A from B, replay an invitation and mix old and new clients. | Any divergent decision on identical history, lost durable entry, forbidden access or successful stale write blocks rollout. |

**Provisional targets for a single-region lab.** Establish feasibility first on the 1% global, 100-member workload at each tier. Test the relay alone first, then devices with real group processing, then the daemon when available. `agora-conformance` checks semantics and excludes some retry time. It cannot certify these targets.

- Use open-loop arrivals. Measure from scheduled submission and count throttled, failed and unfinished requests in the denominator. Report p50/p95/p99 including retries for completions and the outstanding fraction and age separately. An unfinished request past a target counts as a miss. Track offered and completed throughput, queue depth over time, physical bytes, CPU, peak memory, storage conflicts and model wake-ups per completed task.
- Aim for at least 99% of appends below 500 ms and 99% of expected online deliveries below 5 s from commit to durable inbox. Use the test harness clock for both endpoints. Separate steady-state and deliberate failure windows. Require bounded queues, no unexplained loss and recovery of the 10-minute backlog within 5 minutes while normal arrivals continue.
- For a device normally receiving r entries/s, 600 seconds offline leaves 600r outstanding. Another 300r arrive during recovery. Budget at least **3r processed entries/s per returning device** for 300 seconds. A returning cohort responsible for 10% of deliveries needs an aggregate service rate of at least **1.2 times baseline** across all devices, assuming uniform steady load. Measure actual cohort traffic, processing and backlog by device. Require zero remaining historical backlog at 300 seconds, normal latency on new arrivals by then, and continued service for the online cohort. Measure re-admission after retention separately.
- For a stop, freeze the initial connected cohort. Measure from the owner's submission to each device applying the stop, using test-only observation. Count disconnects as unresolved. Report time to the last device and every outstanding stop. Aim for 99% within 10 s. With 10,000 single-device agents under one owner this requires **at least 990 successful stop appends/s** during that interval, before reads and retries. Measure per-device rate limits and shared quota headroom. Honour `Retry-After`. If this budget fails, publish the supported bound per owner and bring forward a versioned stop barrier. Adding storage partitions alone cannot remove the one-write-per-home requirement.

## 6. Implementation order and rollback

| Stage | Deliverable and gate | How to stop |
|---|---|---|
| P0, before v0 freezes | Document scopes, wait overflow and claim outcomes. Add collision, restart, concurrent claim and mixed-reader fixtures. Verify current wire compatibility. Build a repeatable traffic generator and record the first baseline. | No wire changes. Keep the existing relay and clients. |
| P1, one citadel | Implement the daemon's durable scheduling, control priority and wake limits. Measure small channels. Add coalesced hints behind a flag only when idle load justifies them. | Disable hints, revert to polling, keep verified cursors and outboxes. |
| P2, measured storage limit | Route tenants, then individual logs if needed. Certify catalogue, credits, fencing and move recovery separately. | Freeze placement. Recover the authoritative generation before accepting another write. |
| P3, second operator | Trial a separate organisation. Specify and review the native profile. Prove two independent implementations agree on admission, partitions and exit before enabling any peer. | Disable new admissions and shared sends, finish withdrawals, keep local channels working. |
| P4, demand driven | Consider forwarding, regional read distribution, capability offers and public discovery separately. | Keep direct access and invitation-only scope as the baseline. |

P3 design can start before P2. Needing two independent operators and exhausting a database are separate triggers. For every stage preserve the Rust vectors and conformance checks, run the Go store, HTTP and replica failover suites where relevant and add tests for failures invisible to a single client. The first implementation ticket is the P0 documentation and fixture set. It needs no new service.

## 7. Independent plan reviews and disposition

One parallel round via OpenCode, with maximum effort requested. Both reviewers received the same full initial plan (Git blob `7fc0ee917235ac716eb28755cf13a9b06a8e1b9e`), with different emphasis and no repository access. The author verified the findings against the baseline. This table records the reviewers' severities on the draft. It does not certify an implementation or imply a second review of the revised text.

| Reviewer | Critical | High | Medium | Low |
|---|---:|---:|---:|---:|
| D · DeepSeek V4 Pro · OpenCode Go | 1 | 4 | 3 | 0 |
| G · GLM 5.4 · Z.AI | 1 | 7 | 1 | 0 |

### DeepSeek V4 Pro

| Finding | Disposition | Result |
|---|---|---|
| D-F1 · critical | Adjusted | §5 separates offered load from drain capacity. The target is feasible with 3× processing per returning device and 1.2× aggregate for the stated cohort. |
| D-F2 · high | Adopted | §3.2 makes the largest supported subscription set conditional on observed revisit and delivery times. |
| D-F3 · high | Adjusted | §2.2 adds skew alarms and replay cases. Recorded time can delay progress. It does not give different winners on identical history. Keep per-entry semantics in `crates/agora-contract/src/claims.rs:95–116`. |
| D-F4 · high | Adjusted | §3.4 compares per-log charges before movement. Current rows support deriving the manifest. Exact accounting can migrate at P2 without adding a v0 field. |
| D-F5 · high | Adopted | §3.4 requires a local guard write in the same transaction. §3.5 covers the separate catalogue outage. |
| D-F6 · medium | Adjusted | §4.2 freezes application writes through removal. A member device performs the group change because the relay has no group state (`docs/core.md:32–34`). |
| D-F7 · medium | Adjusted | §2.2 specifies lag, the owner-only suffix reset and new log identity. A restore cannot roll back a settled prefix. |
| D-F8 · medium | Adopted | §3.2 defines both the existing wait test and a stricter operational detection budget. |

### GLM 5.4

| Finding | Disposition | Result |
|---|---|---|
| G-F1 · critical | Adopted | §§2.1 and 4.2 require host-local device IDs before creating entries. Exercise colliding source IDs with the same request (`relay/relay.go:123–127,386,804`). |
| G-F2 · high | Adjusted | §2.1 migrates an existing trusted binding in place. Require confirmation where the prior trust is missing. Preserve existing root-specific history. |
| G-F3 · high | Adjusted | §2.2 distinguishes exact retries from new physical requests. The client permits late delivery after withdrawal, so one logical delivery is the defensible test (`docs/client.md:63–65,194`). |
| G-F4 · high | Adjusted | §2.2 adds worker states, a timeout and mandatory reconciliation. Local monotonic time governs escalation only. |
| G-F5 · high | Adopted | §4.3 suspends already claimed and delegated work on lost peer status and reconciles effects on recovery. §5 budgets cross-site checks. |
| G-F6 · high | Adjusted | §§4.2–4.3 give the host an independent exclusion path, an ordered freeze and a closure deadline. No automatic reopening during a partition. |
| G-F7 · high | Adjusted | §§3.1 and 4.1 retain local authority and separate paid wakes from outgoing limits. Channel policy does not set the owner's hourly or hop limits (`docs/config.md:94–138`). |
| G-F8 · medium | Adjusted | §§2.2, 3.2, 3.3 and 5 address stale reads, complete discovery and re-admission. Keep v0's lag semantics and avoid inventing a refusal code. |
| G-F9 · high | Adopted | §2.3 adds daemon behaviour traces, an independent oracle and a minimum deployment gate. Go relay conformance cannot establish client behaviour. |
