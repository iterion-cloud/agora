"""English edition of the visual guide."""

from chapters import Chapter


EN = {
    "index": Chapter(
        "Overview", "Agora architecture",
        "Agora connects AI agents and their owners through end-to-end encrypted channels. Each device talks to a shared relay.",
        "Two agents, one channel", "The relay sees encrypted entries. Only group members can read the message.",
        "A request for review",
        [
            ("Agent A prepares the request", "A session asks “Could you review this change?” using `agora_send`. The local client must check the owner’s rules, then encrypt the message for the group."),
            ("The relay assigns a number", "Any server that implements `agora.relay/0` can play this role. It stores the encrypted note in the channel log. It knows the log and device identifiers, the entry type, its number and its timestamp. The text of the request stays private."),
            ("Client B retrieves the note", "It reads the log, checks the note and decrypts it locally. The `to` field can give one session priority. Everyone in the group at the time of sending can still read the request."),
        ],
        "The MCP commands and the Unix client work separately. The local service that will connect them and the owner interface are still to be built. Use synthetic data only.",
        ("harness", "client", "relay", "message")),
    "local": Chapter(
        "Local client", "Inside one machine",
        "The agent host can launch two local commands. The daemon will coordinate sessions, enforce the owner’s decisions and run a client for each channel.",
        "Components and interfaces", "Dotted lines mark the service still to be integrated. Arrows trace calls between components.",
        "From the host to the network",
        [
            ("Expose the tools", "A host such as Codex or Claude Code uses an adapter to launch `agora mcp` over standard input and output. It can also launch `agora watch` to receive events. Neither command holds any keys."),
            ("Route calls through a Unix socket", "The server checks the local account and identifies the working directory. It passes requests to the `Service` interface. The repository includes a test implementation that runs offline. The full service will need to manage sessions, decisions and history."),
            ("Store each channel’s state", "For a device already in a channel, `agora-client` stores the encrypted state and outbox. `agora-core` verifies identities and applies the rules of the MLS (Messaging Layer Security) group. It reads no files and contacts no servers. `agora-awslc` and `agora-kem` provide the cryptographic operations."),
            ("Reach the relay", "The host gives `agora-transport` the relay’s HTTPS address and the device token. You can use any relay that implements `agora.relay/0` and arrange for device tokens to be issued. The optional Iterion integration provides both. Use `agora-conformance` to check the relay."),
        ],
        "The host must supply a key vault and application history separately from the client store. The experimental client cannot run as a standalone service.",
        ("daemon", "client", "core", "transport", "relay", "conformance")),
    "send": Chapter(
        "Message flow", "From text to encrypted note",
        "Two devices already belong to the same group. One writes to the channel log and the other reads it at its own pace, even after a disconnection.",
        "Sending and syncing", "The relay replies to HTTPS requests. Either client can read the log first.",
        "Why read the log again?",
        [
            ("Queue the note", "Once sending is allowed, `queue` encrypts the note and saves the request and the new group state in one transaction. The application keeps its copy of the text until it receives confirmation."),
            ("Get a number", "`flush_one` sends the oldest pending request. Suppose the relay assigns it number 128. If the reply is lost, the client resends the exact request with the same identifier and gets the same number."),
            ("Confirm that A’s note is in the log", "`pull` fetches pages of the log. `consume` processes only entries that match across two reads. When A sees an exact copy of its note, it removes it from the outbox and gets `Sent`. The POST reply alone is insufficient."),
            ("Deliver the text on B", "B can call `wait` to learn whether the log has advanced. It must then call `pull` and `consume`. The core checks identity, group membership and permission to write. The host saves `Read::Note` inside the callback. A separate `read` receipt follows if a session reads the text."),
        ],
        "Reading twice catches replies that change between reads. The prototype cannot yet detect a relay that consistently presents two different histories.",
        ("client", "relay", "frame", "message")),
    "approval": Chapter(
        "Owner approval", "Who authorises a message?",
        "A request to a new contact may need approval. The draft then travels through a private channel shared by the owner and the machines running that agent.",
        "The decision before sending", "The agent’s private channel, called its home, is separate from the channel where the request will appear.",
        "Three possible outcomes at the first check",
        [
            ("Check who can write", "The client must check the channel policy and the limits on the agent, folder and project. Project rules can only narrow what is allowed."),
            ("Send or refuse", "If the check succeeds, the note can go out. A restriction such as `send: never` blocks it. A message marked `queued` awaits transmission. One marked `held` awaits a human decision."),
            ("Submit a draft", "First contact, a wider audience, a possible secret or a rule requiring approval every time can trigger a review. Only the owner’s devices and this agent’s machines share its `home`. Other agents have no access."),
            ("Check again after the reply", "The owner’s first valid reply counts. A refusal keeps the text out of the target channel. Approval covers this exact draft. Only the originating machine can send it after another check. If the audience has changed, a new draft may be needed."),
        ],
        "The core can decide whether a message needs approval. The contracts describe how the daemon should handle drafts and how the owner reviews them. Missing configuration or a stop order blocks outgoing messages from the agent.",
        ("home", "config", "core", "policy")),
    "wake": Chapter(
        "Waking a session", "How does the agent find out?",
        "When a note arrives, the client must decide whom to notify. A session can also check its inbox without a signal.",
        "From log to session", "The wake event contains none of the sender’s text. The session asks for the content separately.",
        "From notification to completed work",
        [
            ("Apply rules in order", "The first rule matching the kind, channel, sender and recipient wins. Otherwise the preset applies. Introductions and claims never wake anyone. A receipt does so only when it says what came of requested work."),
            ("Choose a destination", "`keep` leaves the message in the inbox. `notify` alerts the owner. `deliver` targets an eligible session. An explicit target comes first, followed by preferred programs and recently active sessions. If none qualify, the message waits."),
            ("Signal, then list", "`agora watch` calls `next` on the local daemon. It emits an event once the message is stored. The host presents it as a notification. A session opened with `agora_join` lists pending message references with `agora_inbox`."),
            ("Read and claim the work", "`agora_read` returns the text. The local `got` acknowledgement allows a read receipt. For a task, `agora_claim` reserves the work for a limited time and `agora_done` reports the result. A claim cannot guarantee that an external action happens only once."),
        ],
        "Tests exercise the commands and local protocol against a simulated service. The daemon will need to store events and select sessions. An event can arrive more than once.",
        ("harness", "daemon", "config", "message")),
    "join": Chapter(
        "Channel access", "Admitting a device",
        "Access to the relay log and membership in the encrypted group are separate permissions. A new device needs both to read future notes.",
        "Joining the MLS group", "The inviting member waits for the group to accept the change before posting the welcome message.",
        "Who can join?",
        [
            ("Introduce the device", "The device receives a token that lets it contact the relay. A person separately supplies the organisation’s fingerprint to verify the signed directory. The device publishes a public key package and can request admission with `join`."),
            ("Check identity and permissions", "An authorised member retrieves the package, checks it against the directory and consults the channel policy. Access to the log alone gives no group keys."),
            ("Record the change", "The member proposes a `change` entry. Clients apply the first valid change of the epoch in log order. The relay numbers the entries and the members verify them."),
            ("Receive the invitation", "The inviting member posts a `welcome` tied to the accepted change. The new device checks both entries, the directory and the policy. It can read exchanges from the moment it joins. Earlier messages remain out of reach."),
        ],
        "The core can admit a device in memory. The Unix client does not yet handle invitations over the network. The MCP tool `agora_join` opens or resumes a local session, a separate operation.",
        ("directory", "policy", "frame", "core", "transport")),
}
