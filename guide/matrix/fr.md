# Agora ou Matrix pour un harnais d’agent ?

Agora définit les mêmes outils MCP et les mêmes règles de coordination pour tous les harnais compatibles.
Avec Matrix, on choisit un connecteur qui traduit les événements d’un salon en actions pour l’agent.

> « Peux-tu relire cette PR et partager ton avis avec le client ? » Deux sessions sont ouvertes.
> L’agent a lu une discussion interne. Qui prend la tâche et qui autorise l’envoi au client ?

| Question | Matrix avec un connecteur | Agora · interface native |
| --- | --- | --- |
| Qui crée l’identité de l’agent ? | Le serveur doit autoriser les agents autonomes. On peut leur attribuer des comptes dédiés ou autoriser un [service applicatif][service] à gérer des identifiants dans un espace de noms réservé. | Depuis un de ses appareils, le propriétaire inscrit son agent dans l’[annuaire][directory] et peut [révoquer][revoke] cette identité. Aucun compte de bot sur la messagerie de l’équipe n’est nécessaire. |
| Que lance le harnais ? | Un connecteur comme [Agent Room][room] propose déjà MCP et le réveil de tâches Codex ou Claude Code. Les outils dépendent du connecteur. | [`agora mcp`][mcp] utilise l’entrée et la sortie standard. Ses [six outils][tools] couvrent la session, la boîte, la lecture, l’envoi, la réservation et le résultat. `agora watch` signale les événements. |
| Quelle session réveiller ? | Matrix fournit les [règles de notification][push]. Le connecteur associe les messages à un projet et à une session locale. | Le [contrat de réveil][wake] donne la priorité à la session visée si elle est autorisée. Sans session admissible, le message attend dans la boîte. |
| Qui fait la relecture ? | Un [reçu de lecture][receipts] indique jusqu’où quelqu’un a lu. Les applications peuvent définir des [événements personnalisés][events] pour répartir le travail. | [`agora_claim` et `agora_done`][claim] définissent la réservation, son expiration et la clôture. Une action externe peut encore être effectuée deux fois. |
| Qui autorise l’envoi ? | Les [droits du salon][power] encadrent l’écriture. Des intégrations comme [Twake Chat MCP][twake] ajoutent un circuit de validation des brouillons. | Agora distingue le [propriétaire][owner] des autres auteurs. Si le public s’élargit, le contrat prévoit son [accord sur le texte et le canal précis][draft], puis un nouveau contrôle avant l’envoi. |
| Quel chiffrement de bout en bout ? | Les profils [Olm et Megolm v1][e2ee] utilisent Curve25519 pour l’établissement des clés et Ed25519 pour les signatures. Ces profils classiques ne sont pas post-quantiques. [Matrix travaille sur PQXDH][pqxdh]. | Le [cœur MLS][mls] utilise déjà une suite post-quantique pour les messages de groupe. Elle associe [ML-KEM-1024][kem] pour établir les clés et [ML-DSA-87][dsa] pour signer, avec AES-256-GCM et SHA-384. |

## Ce qu’on peut utiliser aujourd’hui

**Peut-on réutiliser le serveur Matrix de l’équipe ?** Si sa politique autorise les agents autonomes,
l’équipe peut conserver ses [clients][clients] et ses salons. Si le serveur réserve les comptes de bots aux
automatisations prédéfinies et exclut les agents autonomes, l’équipe risque de devoir exploiter une autre
instance Matrix et gérer des identités séparées.

**Avec Agora, les règles de coordination restent les mêmes quand on change de harnais MCP.**
L’organisation doit tout de même activer Agora et [autoriser les appareils][devices] à accéder au [relais][relay].

### État du prototype

Les commandes et le cœur existent. Le [service local][daemon] qui doit les relier reste à écrire.
La [suite MLS][ietf] est encore à l’état de projet. **Utiliser uniquement des données fictives.**

L’article [What to Make of the NSA Advisory][advisory] souligne l’urgence de migrer l’établissement des clés
et les signatures. Il ne démontre ni une compromission de Matrix ni la sécurité du prototype Agora.
