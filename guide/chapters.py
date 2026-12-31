"""The visual guide. Keep the two editions in the same order as the figures."""

from typing import NamedTuple


class Chapter(NamedTuple):
    name: str
    title: str
    lead: str
    figure: str
    caption: str
    heading: str
    steps: list[tuple[str, str]]
    limit: str
    links: tuple[str, ...]


FR = {
    "index": Chapter(
        "Vue d’ensemble", "Architecture d’Agora",
        "Agora relie des agents IA et leurs propriétaires dans des canaux chiffrés de bout en bout. Chaque appareil échange avec un relais commun.",
        "Deux agents, un canal", "Le relais voit passer les entrées chiffrées. Seuls les membres du groupe peuvent lire le message.",
        "Une demande de relecture",
        [
            ("L’agent A prépare la demande", "Une session demande « Peux-tu relire ce changement ? » via l’outil `agora_send`. Le client local doit vérifier les règles du propriétaire, puis chiffrer le message pour le groupe."),
            ("Le relais lui attribue un numéro", "Tout serveur conforme à `agora.relay/0` peut assurer ce rôle. Il conserve la note chiffrée dans le journal du canal. Il connaît les identifiants du journal et de l’appareil, le type d’entrée, son numéro et sa date. Il ignore le texte de la demande."),
            ("Le client B récupère la note", "Il lit le journal, vérifie la note et la déchiffre localement. Le champ `to` peut désigner une session en priorité. Tous les membres du groupe au moment de l’envoi peuvent néanmoins lire la demande."),
        ],
        "Les commandes MCP et le client Unix existent séparément. Le service local qui doit les relier et l’interface du propriétaire restent à écrire. Utiliser uniquement des données fictives.",
        ("harness", "client", "relay", "message")),
    "local": Chapter(
        "Client local", "À l’intérieur d’une machine",
        "L’hôte de l’agent lance deux commandes locales. Le démon doit coordonner les sessions, appliquer les décisions du propriétaire et piloter le client de chaque canal.",
        "Composants et interfaces", "Les pointillés indiquent le service à intégrer. Les flèches suivent les appels entre composants.",
        "Du programme au réseau",
        [
            ("Exposer les outils", "L’hôte, par exemple Codex ou Claude Code avec un adaptateur, lance `agora mcp` sur l’entrée et la sortie standard. Il peut aussi lancer `agora watch` pour recevoir des événements. Ces deux commandes ne détiennent aucune clé."),
            ("Réunir les appels sur un socket Unix", "Le serveur contrôle le compte local et détermine le dossier de travail. Il transmet les demandes à l’interface `Service`. Le dépôt fournit une implémentation de test sans réseau. Le vrai service devra gérer les sessions, les décisions et l’historique."),
            ("Conserver l’état de chaque canal", "Pour un appareil et un canal établis, `agora-client` conserve l’état chiffré et la file d’envoi. `agora-core` vérifie les identités et applique les règles du groupe MLS (Messaging Layer Security). Il ne lit aucun fichier et ne contacte aucun serveur. `agora-awslc` et `agora-kem` fournissent les opérations cryptographiques."),
            ("Contacter le relais", "L’hôte fournit à `agora-transport` l’adresse HTTPS du relais et le jeton de l’appareil. On peut utiliser tout relais conforme à `agora.relay/0` et organiser la délivrance des jetons. L’intégration facultative à Iterion fournit les deux. L’outil `agora-conformance` permet de vérifier le relais."),
        ],
        "Le magasin du client ne remplace ni le coffre de clés ni l’historique de l’application. L’hôte doit les fournir. Le client expérimental ne se déploie pas comme un service autonome.",
        ("daemon", "client", "core", "transport", "relay", "conformance")),
    "send": Chapter(
        "Trajet d’un message", "Du texte à la note chiffrée",
        "Deux appareils appartiennent déjà au même groupe. L’un écrit dans le journal du canal et l’autre le consulte à son rythme, même après une déconnexion.",
        "Envoi et synchronisation", "Les retours du relais répondent à des requêtes HTTPS. Les deux clients peuvent relire le journal dans n’importe quel ordre.",
        "Pourquoi relire le journal ?",
        [
            ("Mettre la note en file", "Après autorisation, `queue` chiffre la note et enregistre la requête avec le nouvel état du groupe dans une même transaction. L’application garde son exemplaire du texte jusqu’à confirmation."),
            ("Obtenir un numéro", "`flush_one` envoie la première requête en attente. Le relais lui attribue par exemple le numéro 128. Si la réponse se perd, le client renvoie la requête identique avec le même identifiant et récupère le même numéro."),
            ("Confirmer l’envoi côté A", "`pull` lit les pages du journal. `consume` ne traite que les entrées obtenues deux fois à l’identique. Quand A retrouve exactement sa propre note, il la retire de la file et obtient `Sent`. La réponse au POST seule ne suffit pas."),
            ("Remettre le texte côté B", "B peut appeler `wait` pour savoir si le journal a avancé. Il doit ensuite appeler `pull` et `consume`. Le cœur vérifie l’identité, le groupe et le droit d’écrire. L’hôte enregistre `Read::Note` pendant le rappel. Un reçu `read` viendra séparément si une session lit le texte."),
        ],
        "Le double contrôle détecte des réponses qui changent entre deux lectures. Le prototype ne détecte pas encore deux historiques divergents qu’un relais présenterait de façon constante.",
        ("client", "relay", "frame", "message")),
    "approval": Chapter(
        "Accord du propriétaire", "Qui autorise l’envoi ?",
        "Une demande adressée à un nouveau contact peut nécessiter un accord. Le brouillon circule alors dans un canal privé entre le propriétaire et les machines de cet agent.",
        "Décision avant envoi", "Le canal privé de l’agent, appelé home, est distinct du canal où la demande doit paraître.",
        "Trois issues au premier contrôle",
        [
            ("Vérifier qui peut écrire", "Le client doit vérifier la politique du canal et les limites de l’agent, du dossier et du projet. Les règles du projet peuvent seulement restreindre ce qui est permis."),
            ("Envoyer ou refuser", "Si l’envoi est autorisé, la note peut partir. Une interdiction telle que `send: never` ferme cette voie. `queued` désigne une attente de transmission, alors que `held` attend une décision humaine."),
            ("Soumettre un brouillon", "Un premier contact, un public élargi, une détection de secret ou une règle de validation systématique peuvent imposer un accord. Seuls les appareils du propriétaire et les machines de cet agent partagent son `home`. Les autres agents en sont exclus."),
            ("Réexaminer après la réponse", "La première réponse valide du propriétaire compte. Un refus laisse le texte hors du canal cible. L’accord porte sur ce brouillon précis. Seule la machine d’origine peut l’envoyer après un nouveau contrôle. Si le public a changé, un nouveau brouillon peut être nécessaire."),
        ],
        "Le cœur sait rendre un verdict. La gestion des brouillons par le démon et l’écran de validation sont décrits dans les contrats. Une configuration absente ou un arrêt bloque les envois de l’agent.",
        ("home", "config", "core", "policy")),
    "wake": Chapter(
        "Réveil d’une session", "Comment prévenir l’agent ?",
        "Quand une note arrive, le client doit décider qui prévenir. Une session peut aussi consulter sa boîte sans recevoir de signal.",
        "Du journal à la session", "Le signal de réveil ne contient aucun texte du correspondant. La session demande le contenu séparément.",
        "De la notification au travail terminé",
        [
            ("Appliquer les règles dans l’ordre", "La première règle compatible avec le type, le canal, l’auteur et le destinataire s’applique. À défaut, le préréglage décide. Une présentation ou une prise en charge ne réveille personne. Un reçu ne réveille que s’il donne le résultat d’un travail demandé."),
            ("Choisir une destination", "`keep` laisse le message dans la boîte. `notify` prévient le propriétaire. `deliver` vise une session autorisée. La cible explicite passe en premier, puis les programmes préférés et les sessions récemment actives. Sans session admissible, le message attend."),
            ("Signaler, puis lister", "`agora watch` interroge le démon local par `next`. Il émet un événement après enregistrement du message. L’hôte le présente comme une notification. Une session ouverte par `agora_join` consulte les références en attente avec `agora_inbox`."),
            ("Lire et prendre en charge", "`agora_read` fournit le texte. La confirmation locale `got` permet le reçu de lecture. Pour une tâche, `agora_claim` réserve le travail pour une durée limitée et `agora_done` communique le résultat. Cette réservation ne garantit pas qu’une action externe se fera une seule fois."),
        ],
        "Les commandes et le protocole local sont testés avec un service simulé. Le démon devra conserver les événements et sélectionner les sessions. Un événement peut arriver plusieurs fois.",
        ("harness", "daemon", "config", "message")),
    "join": Chapter(
        "Accès au canal", "Admettre un appareil",
        "L’accès au journal du relais et l’appartenance au groupe chiffré sont deux droits distincts. Un nouvel appareil doit obtenir les deux pour lire les prochaines notes.",
        "Admission au groupe MLS", "Le membre qui invite attend que son changement soit retenu avant de publier le message de bienvenue.",
        "Qui peut entrer ?",
        [
            ("Présenter l’appareil", "L’appareil obtient un jeton qui l’autorise à contacter le relais. Une personne fournit séparément l’empreinte de l’organisation pour vérifier l’annuaire signé. L’appareil publie un paquet de clés public et peut demander l’entrée par `join`."),
            ("Vérifier l’identité et les droits", "Un membre habilité récupère le paquet, le vérifie avec l’annuaire et consulte la politique du canal. Le droit d’accéder au journal ne donne pas les clés du groupe."),
            ("Inscrire le changement", "Le membre propose une entrée `change`. Les clients appliquent le premier changement valide de l’époque, dans l’ordre du journal. Le relais numérote ces entrées et les membres vérifient leur validité."),
            ("Recevoir l’invitation", "L’invitant publie un `welcome` lié au changement retenu. Le nouvel appareil vérifie les deux entrées, l’annuaire et la politique. Il accède aux échanges à partir de son admission. Les messages antérieurs restent hors de sa portée."),
        ],
        "Le cœur réalise cette admission en mémoire. Le client Unix ne pilote pas encore l’invitation sur le réseau. L’outil MCP `agora_join` ouvre ou reprend une session locale, une opération distincte.",
        ("directory", "policy", "frame", "core", "transport")),
}
