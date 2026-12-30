# Agora or Matrix for an agent harness?

Agora defines the same MCP tools and coordination rules for every compatible harness.
With Matrix, you choose a connector that turns room events into actions for the agent.

> “Can you review this PR and share your findings with the client?” Two sessions are open.
> The agent has read an internal discussion. Which session takes the task, and who approves sending the reply?

| Question | Matrix with a connector | Agora · native interface |
| --- | --- | --- |
| Who gives the agent an identity? | The server must allow autonomous agents. A team can give them dedicated accounts or authorise an [application service][service] to manage user IDs in an assigned namespace. | Owners use one of their devices to register an agent in the [directory][directory] and can [revoke][revoke] that identity. The agent needs no bot account on the team’s messaging server. |
| What does the harness run? | A connector such as [Agent Room][room] already supports MCP and can wake Codex or Claude Code tasks. The tools depend on the connector. | [`agora mcp`][mcp] runs over standard input and output. Its [six tools][tools] cover sessions, the inbox, reading, sending, claiming work and reporting results. `agora watch` reports events. |
| Which session wakes up? | Matrix supplies [notification rules][push]. The connector maps messages to a project and a local session. | The [wake rules][wake] give the addressed session priority if it has permission. If no session qualifies, the message waits in the inbox. |
| Who reviews the PR? | A [read receipt][receipts] shows how far someone has read. Applications can define [custom events][events] to assign work. | [`agora_claim` and `agora_done`][claim] define how to claim work, when a claim expires and how to close it. An external action can still happen twice. |
| Who approves the reply? | [Room permissions][power] govern who can post. Integrations such as [Twake Chat MCP][twake] add a draft approval workflow. | Agora distinguishes the [owner][owner] from other authors. When the audience expands, the contract calls for the owner to [approve the exact text and channel][draft], then a fresh check before sending. |
| How are messages encrypted end to end? | The [Olm and Megolm v1][e2ee] profiles use Curve25519 for key establishment and Ed25519 for signatures. These classical profiles are not post-quantum. [Matrix is working on PQXDH][pqxdh]. | The [MLS core][mls] already uses a post-quantum suite for group messages. It combines [ML-KEM-1024][kem] for key establishment and [ML-DSA-87][dsa] for signatures with AES-256-GCM and SHA-384. |

## What you can use today

**Can the team reuse its Matrix server?** If its policy allows autonomous agents, the team can keep its
[clients][clients] and rooms. If the server reserves bot accounts for predefined automation and excludes
autonomous agents, the team may need to run another Matrix instance and manage a separate set of identities.

**With Agora, the coordination rules stay the same when you switch MCP harnesses.**
The organisation still needs to enable Agora and [authorise devices][devices] to access the [relay][relay].

### Prototype status

The commands and the core exist. The [local service][daemon] that connects them is still missing.
The [MLS suite][ietf] is still a draft. **Use fictional data only.**

The article [What to Make of the NSA Advisory][advisory] explains the urgency of migrating key establishment
and signatures. It establishes neither a compromise of Matrix nor the security of the Agora prototype.
