"""Standalone SVG figures, also embedded in the visual guide."""

from html import escape
from pathlib import Path

ART = (Path(__file__).with_name("art.svg").read_text().split("<defs>")[1].split("</defs>")[0].strip())
COLORS = {
    "ink": ("#f0f5f8", "#9eb8c2", "#1a3b47"),
    "mint": ("#e0faf0", "#3bb89b", "#005e51"),
    "gold": ("#fff7e6", "#d79329", "#885014"),
    "blue": ("#edf2ff", "#94a9e3", "#34558e"),
}
INK = "#14323d"
GRAY = "#425a67"
GREEN = "#007d69"


def text(x, y, label, size=17, color=INK, bold=False, mono=False):
    style = ' font-weight="700"' if bold else ""
    if mono:
        style += ' font-family="Consolas, Liberation Mono, monospace"'
    return f'<text x="{x}" y="{y}" font-size="{size}" fill="{color}"{style}>{escape(label)}</text>'


def node(x, y, name, sub="", tone="ink", w=232, h=72):
    fill, line, ink = COLORS[tone]
    dash = ' stroke-dasharray="6 4"' if tone == "gold" else ""
    box = (f'<rect x="{x-w/2}" y="{y-h/2}" width="{w}" height="{h}" rx="12" '
           f'fill="{fill}" stroke="{line}" stroke-width="1.7"{dash}/>')
    return (f'<g class="node {tone}">' + box + text(x, y-4 if sub else y+6, name, 19, ink, True)
            + (text(x, y+19, sub, 16, ink) if sub else "") + "</g>")


def arrow(path, dashed=False):
    style = ' stroke-dasharray="6 5"' if dashed else ""
    return (f'<path d="{path}" fill="none" stroke="{GREEN}" stroke-width="2.2" '
            f'marker-end="url(#arrow)"{style}/>')


def group(step, *shapes):
    return f'<g data-step="{step}">\n' + "\n".join(shapes) + '\n</g>'


def overview(t, mobile=False):
    parts = []
    actors = [
        ("computer", t("Agent A", "Agent A"), t("Client émetteur", "Sending client")),
        ("relay", t("Relais Iterion", "Iterion relay"), t("Journal du canal", "Channel log")),
        ("computer", "Agent B", t("Client destinataire", "Receiving client")),
    ]
    for i, (drawing, name, caption) in enumerate(actors):
        flip = "translate(220 0) scale(-1 1)" if i == 0 else ""
        if mobile:
            x, y = 228, 87 + 178*i
            at = f"translate(8 {y-55}) scale(.6)"
        else:
            x, y = 141 + i*339, 248
            at = f"translate({x-110} 36)"
        parts.append(group(i+1, f'<g transform="{at}"><use href="#{drawing}" transform="{flip}"/></g>',
                           text(x, y, name, 23 if not mobile else 19, INK, True),
                           text(x, y+27, caption, 18 if not mobile else 15, GRAY)))
    for i, action in enumerate([t("Envoi", "Send"), t("Récupération", "Fetch")]):
        x = 320 + 320*i
        envelope = (f'<g class="letter leg-{i}" stroke="{GREEN}" stroke-width="2">'
                    '<circle r="23" fill="#edfcf7" stroke="#9cdcca" stroke-width="1.4"/>'
                    '<rect x="-12" y="-8" width="24" height="17" rx="3" fill="#fff"/>'
                    '<path d="M-11-6 0 2 11-6" fill="none" stroke-linejoin="round"/></g>')
        if mobile:
            y = 177 + 178*i
            parts.extend([arrow(f"M76 {y-24}v48"), text(192, y+5, action+" · HTTPS", 15, GREEN, True),
                          f'<g transform="translate(76 {y}) scale(.72)" opacity="0" class="mobile-letter">{envelope}</g>'])
        else:
            parts.extend([arrow(f"M{x-58} 132h116"),
                          f'<g transform="translate({x} 132)">{envelope}</g>',
                          text(x, 92, action, 17, GREEN, True), text(x, 180, "HTTPS", 15, GRAY, mono=True)])
    return (320, 530, parts) if mobile else (960, 312, parts)


def local(t):
    return 960, 490, [
        '<path d="M25 438H935" stroke="#d4e0e4"/>',
        group(1, node(135, 72, t("Session d’agent", "Agent session"), "MCP · stdio", w=218),
              arrow("M245 72H348"), node(480, 72, "agora mcp", t("6 outils", "6 tools"), "mint", 256),
              node(825, 72, "agora watch", t("Événements", "Events"), "mint", 218)),
        group(2, arrow("M480 109V177"), arrow("M825 109V215H655"),
              text(584, 150, t("Socket Unix", "Unix socket"), 16, GREEN, True),
              node(480, 215, t("Service du démon", "Daemon service"), t("À intégrer", "To be integrated"), "gold", 340),
              node(135, 215, t("Propriétaire", "Owner"), t("Règles et accords", "Rules and approvals"), w=218),
              arrow("M245 215H306", True), arrow("M480 252V317", True)),
        group(3, node(480, 355, "agora-client", t("État et file d’envoi", "State and outbox"), "mint", 256),
              arrow("M351 355H248"), node(135, 355, "agora-core", t("Groupe MLS", "MLS group"), w=218),
              text(135, 420, "agora-awslc · agora-kem", 15, GRAY, mono=True)),
        group(4, arrow("M609 355H712"), node(825, 355, "agora-transport", t("HTTPS vers Iterion", "HTTPS to Iterion"), "blue", 218),
              text(285, 464, t("Formats communs", "Shared formats") + " · agora-contract", 16, GRAY),
              text(695, 464, t("Tests du relais", "Relay tests") + " · agora-conformance", 16, GRAY)),
    ]


def sequence(t, invite=False):
    labels = ([t("Nouvel appareil", "New device"), t("Relais Iterion", "Iterion relay"),
               t("Membre habilité", "Inviting member")] if invite else
              [t("Client A", "Client A"), t("Relais Iterion", "Iterion relay"), "Client B"])
    xs = [120, 480, 840]
    parts = []
    for i, name in enumerate(labels):
        parts += [node(xs[i], 52, name, tone="mint" if i != 1 else "ink", w=207, h=52),
                  f'<path d="M{xs[i]} 79V451" stroke="#9bb6bd" stroke-width="2" stroke-dasharray="4 5"/>']
    if invite:
        steps = [
            (1, 0, 1, t("Paquet de clés public", "Public key package")),
            (1, 0, 1, t("join · demande facultative", "join · optional request")),
            (2, 1, 2, t("Retrait du paquet", "Key package retrieval")),
            (3, 2, 1, t("change · ajout au groupe", "change · add to group")),
            (3, 1, 2, t("Relecture du changement", "Read back the change")),
            (4, 2, 1, t("welcome · invitation", "welcome · invitation")),
            (4, 1, 0, t("Lecture de change et welcome", "Read change and welcome")),
        ]
    else:
        steps = [
            (1, 0, 0, t("queue · chiffrer et conserver", "queue · encrypt and save")),
            (2, 0, 1, t("flush_one · POST de la note", "flush_one · POST the note")),
            (2, 1, 0, t("Numéro attribué · #128", "Entry number · #128")),
            (3, 1, 0, t("pull × 2 · relire sa note", "pull × 2 · fetch own note")),
            (3, 0, 0, t("consume → Sent", "consume → Sent")),
            (4, 1, 2, t("pull × 2 · lire le journal", "pull × 2 · fetch log")),
            (4, 2, 2, "consume → Note"),
        ]
    for i, (step, src, dst, caption) in enumerate(steps):
        y = 127+i*50
        a, b = xs[src], xs[dst]
        if a == b:
            x = 210 if src == 0 else 750
            parts.append(group(step, node(x, y-9, caption, tone="mint", w=320, h=37)))
        else:
            parts.append(group(step, text((a+b)//2, y-9, caption, 17, INK, True),
                               arrow(f"M{a} {y}H{b-5 if b>a else b+5}")))
    return 960, 474, parts


def approval(t):
    return 960, 436, [
        group(1, node(142, 70, "agora_send", t("Demande de l’agent", "Agent request")),
              arrow("M259 70H360"), node(480, 70, t("Contrôles", "Checks"), t("Politique et limites", "Policy and limits"), "mint")),
        group(2, arrow("M363 94H313V211H262"), text(254, 150, t("Interdit", "Forbidden"), 17, GRAY, True),
              node(142, 211, "not_allowed", t("Aucun envoi", "No send")),
              arrow("M597 70H814V171"), text(813, 54, t("Autorisé", "Allowed"), 17, GREEN, True)),
        group(3, arrow("M480 107V171"), text(560, 145, t("Accord requis", "Needs approval"), 16, GRAY, True),
              node(480, 211, t("Canal privé", "Private channel"), "home · held", "blue"),
              arrow("M480 248V321"), node(480, 361, t("Propriétaire", "Owner"), t("Examine le brouillon", "Reviews the draft"), "blue")),
        group(4, arrow("M363 361H262"), node(142, 361, "declined", t("Refus du propriétaire", "Owner declined")),
              arrow("M597 361H694"), node(814, 361, "approval", t("Nouveau contrôle", "Check again"), "blue"),
              arrow("M814 324V251"), text(745, 292, t("Si autorisé", "If allowed"), 16, GREEN, True),
              node(814, 211, t("Canal cible", "Target channel"), t("Envoi chiffré", "Encrypted send"), "mint")),
    ]


def wake(t):
    return 960, 428, [
        group(1, node(147, 63, t("Message reçu", "Message received"), t("Déjà enregistré", "Already saved")),
              arrow("M264 63H360"), node(480, 63, t("Règles locales", "Local rules"), "wake", "mint")),
        group(2, arrow("M410 100V133H147V169"), node(147, 209, "keep", t("Boîte de réception", "Inbox")),
              arrow("M480 100V169"), node(480, 209, "notify", t("Alerter le propriétaire", "Notify the owner")),
              arrow("M550 100V133H813V169"), node(813, 209, "deliver", t("Session autorisée", "Eligible session"), "mint")),
        group(3, arrow("M813 246V312"), text(702, 286, t("Événement sans texte", "Text-free event"), 16, GREEN, True),
              node(813, 352, "agora watch", t("Signal à l’hôte", "Signal to host"), "mint"),
              arrow("M696 352H600"), node(480, 352, "agora_inbox", t("Liste des messages", "List messages"), "blue")),
        group(4, arrow("M363 352H267"), node(147, 352, "agora_read", t("Texte du message", "Message text"), "blue")),
    ]


FIGURES = {"index": overview, "local": local, "send": sequence, "approval": approval,
           "wake": wake, "join": lambda t: sequence(t, True)}


def compact(slug, t):
    """Vertical views for small screens. Keep the same steps as the full SVG."""
    if slug == "index":
        return overview(t, True)
    if slug in ("send", "join"):
        invite = slug == "join"
        actors = ([t("Appareil", "Device"), t("Relais", "Relay"), t("Membre", "Member")]
                  if invite else ["Client A", t("Relais", "Relay"), "Client B"])
        xs = [70, 200, 330]
        parts = []
        for x, name in zip(xs, actors):
            parts.append(node(x, 44, name, tone="ink" if x == 200 else "mint", w=116, h=46))
            parts.append(f'<path d="M{x} 67V566" stroke="#b8cacf" stroke-width="2" stroke-dasharray="4 5"/>')
        rows = ([
            (1, 0, 1, t("Paquet public", "Public package")),
            (1, 0, 1, t("join facultatif", "Optional join")),
            (2, 1, 2, t("Retrait du paquet", "Take package")),
            (3, 2, 1, "change"),
            (3, 1, 2, t("Relecture", "Read back")),
            (4, 2, 1, "welcome"),
            (4, 1, 0, "change + welcome"),
        ] if invite else [
            (1, 0, 0, "queue"),
            (2, 0, 1, "flush_one"),
            (2, 1, 0, t("Entrée #128", "Entry #128")),
            (3, 1, 0, "pull × 2"),
            (3, 0, 0, "Sent"),
            (4, 1, 2, "pull × 2"),
            (4, 2, 2, "Note"),
        ])
        for i, (step, src, dst, label) in enumerate(rows):
            y = 131 + i*68
            a, b = xs[src], xs[dst]
            if a == b:
                parts.append(group(step, node(a, y-10, label, tone="mint", w=114, h=41)))
            else:
                x = (a+b)//2
                parts.append(group(step, f'<rect x="{x-88}" y="{y-27}" width="176" height="22" fill="#fafcfc"/>',
                                   text(x, y-10, label, 17, INK, True),
                                   arrow(f"M{a} {y}H{b-4 if b>a else b+4}")))
        return 400, 584, parts
    if slug == "local":
        return 400, 540, [
            group(1, node(200, 57, t("Hôte de l’agent", "Agent host"), "agora mcp · agora watch", w=290)),
            group(2, arrow("M200 94v62"), text(265, 131, "Unix", 17, GREEN, True),
                  node(200, 196, t("Service du démon", "Daemon service"), t("À intégrer", "To be integrated"), "gold", 290),
                  arrow("M200 233v52", True)),
            group(3, node(200, 325, "agora-client", t("État et file d’envoi", "State and outbox"), "mint", 290),
                  arrow("M155 362v41H103v31"), node(103, 474, "agora-core", t("Groupe MLS", "MLS group"), w=180)),
            group(4, arrow("M245 362v41H297v31"),
                  node(297, 474, "agora-transport", "HTTPS · Iterion", "blue", 180)),
        ]
    if slug == "wake":
        return 400, 563, [
            group(1, node(200, 60, t("Message reçu", "Message received"), t("Règles locales", "Local rules"), "mint")),
            group(2, arrow("M160 97v32H70v29"), arrow("M240 97v32H330v29"), arrow("M200 97v61"),
                  node(70, 198, "keep", t("Boîte", "Inbox"), w=115),
                  node(200, 198, "notify", t("Propriétaire", "Owner"), w=126),
                  node(330, 198, "deliver", "Session", "mint", 115)),
            group(3, arrow("M330 235v55H200v34"), node(200, 364, "agora watch", t("Signal sans texte", "Text-free signal"), "mint"),
                  arrow("M240 401v31H297v31"), node(297, 503, "agora_inbox", t("Liste", "List"), "blue", 178)),
            group(4, arrow("M207 503H183"), node(90, 503, "agora_read", t("Texte", "Text"), "blue", 171)),
        ]
    return 400, 580, [
        group(1, node(200, 57, "agora_send", t("Contrôles", "Checks"), "mint")),
        group(2, arrow("M145 94v30H70v37"), arrow("M255 94v30H330v37"),
              node(70, 201, t("Refus", "Block"), "never", w=115),
              node(330, 201, t("Envoi", "Send"), t("Autorisé", "Allowed"), "mint", 115)),
        group(3, arrow("M200 94v67"), node(200, 201, "home", "held", "blue", 115), arrow("M200 238v76"),
              node(200, 354, t("Propriétaire", "Owner"), t("Examine le brouillon", "Reviews the draft"), "blue")),
        group(4, arrow("M145 391v42H103v37"), arrow("M255 391v42H297v37"),
              node(103, 510, "declined", t("Refus", "Declined"), w=180),
              node(297, 510, "approval", t("Nouveau contrôle", "Check again"), "blue", 180)),
    ]


def draw(slug, t, title, description, mobile=False):
    w, h, parts = compact(slug, t) if mobile else FIGURES[slug](t)
    drawing = "\n".join(parts)
    return f'''<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {w} {h}" role="img"
    aria-label="{escape(title)}" font-family="Arial, Helvetica, sans-serif" text-anchor="middle">
<title>{escape(title)}</title>
<desc>{escape(description)}</desc>
<defs>
{ART if slug == "index" else ""}
<pattern id="dots" width="18" height="18" patternUnits="userSpaceOnUse">
  <circle cx="9" cy="9" r="0.95" fill="#d7e3e5"/>
</pattern>
<marker id="arrow" markerWidth="7" markerHeight="7" refX="6" refY="3" orient="auto">
  <path d="M0 0 6 3 0 6Z" fill="{GREEN}"/>
</marker>
</defs>
<rect class="paper" width="100%" height="100%" fill="#fafcfc"/>
<rect width="100%" height="100%" fill="url(#dots)"/>
{drawing}
</svg>'''
