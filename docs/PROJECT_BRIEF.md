# SMARTCON — DOCUMENT MAÎTRE DE PROJET ET HANDOFF TECHNIQUE

**Version :** 1.0  
**Date :** 24 novembre 2026  
**Statut :** Architecture cible définie — migration à réaliser  
**Destinataire :** Claude Code

> Reference document supplied by the project owner (kept verbatim, in French). It supersedes `PLAN_MIGRATION_RUST_TAURI.md`. Visual reference for the tray popup: `concept.png`.

---

# 1. Vision du projet

SmartCon est une application Windows qui permet de connecter un iPhone à un PC via Bluetooth, grâce à un ESP32 connecté en USB.

L'objectif est de pouvoir utiliser les fonctionnalités audio de l'iPhone directement sur le PC :

- Recevoir les appels téléphoniques sur le casque connecté au PC.
- Utiliser le microphone du casque PC pour les appels iPhone.
- Écouter les médias de l'iPhone en stéréo sur le PC.
- Gérer les connexions et les téléphones autorisés.
- Gérer les transitions entre musique, appels et retour à la musique.
- Contrôler le fonctionnement depuis une interface compacte dans la zone de notification Windows.

SmartCon doit être simple à utiliser : l'utilisateur ne doit pas avoir besoin de comprendre le fonctionnement interne de l'ESP32, du Bluetooth, des ports COM ou du protocole série.

L'application doit donner l'impression d'un utilitaire Windows natif, discret et toujours accessible.

# 2. Architecture technique retenue

## Décision définitive

L'architecture cible repose sur :

| Composant | Technologie |
|---|---|
| Application desktop | Tauri 2 |
| Backend | Rust stable |
| Frontend | Svelte + TypeScript |
| Styles | CSS |
| Audio Windows | WASAPI via `windows-rs` |
| Décodage SBC | FFmpeg dans un premier temps |
| Communication frontend/backend | Commandes et événements Tauri |
| Transport matériel actuel | USB série |
| Firmware | ESP-IDF / C existant |
| Installation | Installateur Windows + version portable ZIP |

**C# / WPF ne fait pas partie de l'architecture cible.**

Python sera progressivement remplacé par Rust, mais l'application Python existante doit rester fonctionnelle pendant toute la migration.

## Architecture générale

```text
SMARTCON
│
├── Frontend
│   ├── Svelte
│   ├── TypeScript
│   └── CSS
│
├── Tauri 2
│   ├── Gestion des fenêtres
│   ├── System Tray
│   ├── Notifications
│   ├── Cycle de vie
│   └── Commandes / événements
│
└── Backend Rust
    ├── USB / Serial
    ├── Protocol
    ├── Bluetooth / Phone management
    ├── Audio engine
    ├── WASAPI
    ├── SBC / FFmpeg
    ├── Microphone
    ├── Configuration
    ├── Diagnostics
    └── Logging
```

Le backend Rust doit posséder et gérer les ressources USB et audio.

Le frontend ne doit jamais recevoir ni traiter directement les échantillons audio. Il reçoit uniquement des états, des informations et des événements nécessaires à l'interface.

Le moteur doit rester testable indépendamment de Tauri.

Il n'est pas nécessaire de créer deux exécutables indépendants : Rust peut fonctionner comme backend intégré à l'application Tauri, à condition que son cycle de vie soit indépendant de celui de la fenêtre.

# 3. Fonctionnement de l'application : Tray-first

C'est une exigence fondamentale du projet.

SmartCon ne doit pas être conçu comme une application Windows classique avec une fenêtre principale que l'utilisateur doit garder ouverte.

Il doit fonctionner comme un utilitaire de la zone de notification Windows, à l'image d'EarTrumpet.

## Fonctionnement attendu

1. SmartCon démarre avec Windows si cette option est activée.
2. Le backend Rust initialise le pont audio et la connexion matérielle selon les paramètres de démarrage.
3. L'icône SmartCon apparaît dans la zone de notification.
4. Un clic sur l'icône ouvre une petite fenêtre compacte.
5. Un clic extérieur ferme ou masque cette fenêtre.
6. Le moteur Rust reste actif même lorsque la fenêtre est fermée.
7. Un clic ultérieur sur l'icône permet de retrouver l'interface.
8. L'utilisateur peut quitter complètement SmartCon depuis le menu contextuel de l'icône.

## Règles de cycle de vie

Il faut distinguer trois états :

- Application active avec popup visible.
- Application active avec popup masqué.
- Application complètement arrêtée.

Masquer la fenêtre ne doit jamais interrompre :

- La connexion USB.
- Les flux audio.
- La connexion Bluetooth.
- La gestion des appels.
- Le microphone.

Quitter l'application doit en revanche :

- Arrêter proprement les flux audio.
- Libérer les périphériques.
- Fermer le port série.
- Annuler les opérations d'appairage en cours.
- Libérer les ressources Rust.
- Arrêter les tâches de fond.

Utiliser les fonctionnalités Tauri 2 et son API TrayIcon pour gérer le System Tray.

Étudier la destruction de la fenêtre à sa fermeture puis sa recréation depuis le tray, et comparer cette solution avec le simple masquage. Retenir celle qui offre le meilleur compromis entre stabilité, réactivité et consommation mémoire.

Ne pas créer un deuxième moteur audio pour gérer le tray.

# 4. Design et expérience utilisateur

L'interface doit être compacte, moderne et minimaliste.

L'objectif est d'obtenir une expérience proche d'EarTrumpet : accès rapide, informations lisibles et commandes essentielles immédiatement accessibles.

## Deux niveaux d'interface

### A. Interface principale

Elle doit afficher :

- État général de SmartCon.
- État de connexion de l'iPhone.
- État de la connexion d'appel.
- État de la connexion média.
- Périphérique de sortie audio sélectionné.
- Microphone sélectionné.
- Contrôle de démarrage et d'arrêt du pont.
- Accès aux réglages avancés.

Les états doivent être compréhensibles : connecté, déconnecté, connexion en cours, appel actif, lecture média, erreur.

### B. Réglages avancés

Cette partie doit regrouper :

- Gestion des téléphones autorisés.
- Appairage et validation des téléphones.
- Comparaison numérique et challenge d'approbation.
- Sélection des périphériques audio.
- Paramètres audio.
- Démarrage avec Windows.
- Démarrage automatique du pont.
- Journaux et diagnostics USB.

Les détails techniques comme les identifiants VID/PID, le port COM et les informations de diagnostic ne doivent pas encombrer l'interface principale. Ils peuvent être accessibles dans les diagnostics avancés.

Ne pas inventer de fonctionnalités qui n'existent pas dans le code actuel. L'audit doit établir précisément ce qui fonctionne et ce qui reste à développer.

# 5. État actuel du projet

L'application Windows existante utilise :

- Python.
- Tkinter.
- pystray.
- pyserial.
- sounddevice / PortAudio.
- PyAV / FFmpeg.

Principaux fichiers à auditer :

| Fichier | Responsabilité |
|---|---|
| `pc/tray_app.py` | Interface, tray, configuration et cycle de vie |
| `pc/listen.py` | Protocole série, audio, microphone et SBC |
| `pc/phone_control.py` | Commandes et états des téléphones |
| `pc/windows_audio.py` | WASAPI et sessions audio Windows |
| `pc/build_windows.ps1` | Génération de l'exécutable Windows |

L'application actuelle embarque Python et ses dépendances via PyInstaller. L'utilisateur final n'a pas besoin d'installer Python ou FFmpeg séparément.

Elle énumère les ports COM reconnus par Windows, mais ne diagnostique pas actuellement l'absence ou l'état d'un pilote matériel.

Il faut vérifier chaque fonctionnalité directement dans le dépôt. Les informations de ce document ne remplacent pas un audit du code.

# 6. Organisation du nouveau projet

Structure cible proposée :

```text
SmartCon/
│
├── pc/                         # Ancienne application Python
│   ├── tray_app.py
│   ├── listen.py
│   ├── phone_control.py
│   ├── windows_audio.py
│   └── ...
│
├── firmware/                   # Firmware ESP32 existant
│
├── desktop/
│   ├── src/                    # Svelte / TypeScript / CSS
│   │   ├── components/
│   │   ├── views/
│   │   ├── stores/
│   │   ├── services/
│   │   └── styles/
│   │
│   └── src-tauri/
│       ├── Cargo.toml
│       ├── tauri.conf.json
│       └── src/
│           ├── main.rs
│           ├── protocol/
│           ├── transport/
│           ├── audio/
│           ├── phones/
│           ├── settings/
│           ├── diagnostics/
│           ├── tray/
│           ├── ipc/
│           ├── logging/
│           └── app/
│
├── tests/
│
├── installer/
│   ├── windows/
│   └── portable/
│
└── docs/
    ├── ARCHITECTURE.md
    ├── MIGRATION_PLAN.md
    ├── AUDIO.md
    └── VALIDATION.md
```

Cette structure est une cible. Ne déplace pas immédiatement les fichiers existants. Préserve leurs chemins jusqu'à ce que les remplacements soient validés.

# 7. Migration progressive vers Rust

La migration doit se faire par étapes.

Ne réécris pas toute l'application en une seule fois.

## Phase 1 — Audit et mesures de référence

Avant toute modification :

- Analyser le dépôt complet.
- Identifier les fonctionnalités réellement opérationnelles.
- Comprendre le protocole série actuel.
- Identifier les flux audio et leurs formats.
- Analyser les transitions entre appels et médias.
- Identifier les dépendances Python.
- Inventorier les paramètres et les fichiers de configuration.
- Identifier les comportements spécifiques à Windows.

Mesurer également :

- RAM au repos.
- CPU au repos.
- RAM et CPU pendant un appel.
- RAM et CPU pendant une lecture musicale.
- Comportement avec la fenêtre visible et masquée.
- Comportement sur une session prolongée.

Les futures mesures devront inclure tous les processus WebView2 associés à Tauri.

**Livrable :** `docs/ARCHITECTURE_AUDIT.md` et `docs/BASELINE.md`.

## Phase 2 — Initialisation de Tauri et Rust

Créer une application minimale dans `desktop/`.

Mettre en place :

- Tauri 2.
- Svelte.
- TypeScript.
- Configuration Windows.
- Structure modulaire Rust.
- Configuration et journaux.
- Commandes et événements Tauri.
- Gestion des erreurs.
- Cycle de vie de l'application.
- System Tray fonctionnel.

Créer une première interface avec des données simulées.

Les états à prévoir :

- Arrêté.
- Connexion en cours.
- Connecté.
- En attente audio.
- Appel actif.
- Média actif.
- Erreur.

**Validation :** compilation de production, démarrage, ouverture du popup, fermeture du popup et fonctionnement du tray sans matériel connecté.

## Phase 3 — Migration du protocole et de l'USB

Porter le protocole Python existant vers Rust.

Vérifier dans le code les signatures suivantes :

- `PBAUD01!`
- `PBMIC01!`
- `PBSBC01!`
- `PBCTL01!`

Reprendre :

- Les en-têtes.
- Le checksum FNV-1a.
- Les compteurs de séquence.
- Les tailles maximales.
- Les fréquences.
- La validation des trames.
- Les commandes de gestion des téléphones.

Gérer :

- Les trames fragmentées.
- Les erreurs de checksum.
- Les écritures partielles.
- Les délais.
- Les erreurs USB.
- La resynchronisation.
- Les journaux firmware présents dans le flux.
- La libération correcte du port série.

Préserver le comportement DTR/RTS qui évite la réinitialisation de la carte lors de l'ouverture du port. Le vérifier sur le matériel réel.

Conserver l'annulation de l'appairage à la fermeture normale et la désactivation des commandes après cinq secondes sans état valide, si ces comportements sont confirmés dans le code actuel.

Ne jamais ouvrir simultanément le même port série avec les versions Python et Rust.

**Premier jalon fonctionnel :** une application Tauri qui détecte l'ESP32, affiche les téléphones et permet leur gestion avec validation des états et confirmations nécessaires.

## Phase 4 — Diagnostic USB et pilotes

Identifier d'abord la puce USB réelle utilisée par la carte et ses identifiants VID/PID.

Le diagnostic doit différencier, dans la mesure permise par Windows :

- Carte non détectée.
- Problème de câble ou de connexion.
- Périphérique détecté avec problème de pilote.
- Port disponible.
- Port occupé.
- Échec d'ouverture du port.

Ne jamais conclure automatiquement à un pilote manquant lorsque la carte n'est pas détectée.

Si un pilote est réellement absent :

- Proposer le pilote officiel correspondant au matériel.
- Vérifier sa provenance et ses conditions de redistribution.
- Demander une confirmation avant installation.
- Déclencher une élévation administrateur uniquement lorsque nécessaire.
- Gérer les refus, erreurs et absences de réseau.

SmartCon ne doit pas nécessiter des droits administrateur en permanence.

## Phase 5 — Migration du moteur audio

C'est la partie la plus sensible du projet.

La qualité et la latence actuelles doivent être conservées.

### Choix technique

Créer d'abord un prototype WASAPI avec les bindings Rust `windows`.

Le code actuel possède des comportements précis concernant :

- Les catégories Media et Communications.
- Les sessions audio Windows.
- La réduction du volume des autres applications.
- Le choix des périphériques.
- Le routage du microphone.

Il faut vérifier que ces comportements peuvent être reproduits avant de retenir une abstraction comme CPAL.

Conserver initialement FFmpeg pour le décodage SBC via des bindings Rust adaptés.

Vérifier tôt la compilation et la distribution Windows des bibliothèques natives nécessaires.

### Ordre de migration

1. Lecture de la voix d'appel à 8 et 16 kHz.
2. Capture du microphone et transmission vers l'ESP32 uniquement pendant un appel autorisé.
3. Décodage incrémental du SBC à 44,1 et 48 kHz.
4. Lecture média stéréo à 48 kHz.
5. Gestion des transitions entre appels et médias.
6. Gestion des pertes de trames et réinitialisation des buffers.
7. Reprise de toutes les options audio existantes.

Prévoir des files bornées entre les tâches audio. Éviter les opérations bloquantes et les allocations non maîtrisées dans les callbacks audio.

Conserver initialement les paramètres de buffers et de conversion de la version Python comme référence.

### Validation audio

Tester :

- Appels entrants et sortants.
- Microphone PC vers iPhone.
- Audio iPhone vers PC.
- Musique stéréo.
- Transitions musique → appel → musique.
- Déconnexion Bluetooth.
- Débranchement USB.
- Reconnexion.
- Sessions prolongées.

Vérifier la latence, les coupures, la croissance mémoire et le retour normal du volume Windows après un appel.

Ne pas abandonner la version Python tant que les fonctionnalités audio ne sont pas validées sur le matériel réel.

# 8. Configuration et données existantes

Conserver les paramètres existants.

Le fichier actuel est :

`%APPDATA%\SmartCon\settings.json`

Prévoir une migration versionnée de la configuration.

Ne pas perdre :

- Les téléphones autorisés.
- Les préférences audio.
- Le casque sélectionné.
- Le microphone sélectionné.
- Les paramètres de démarrage.
- Les autres options existantes.

Les indices de périphériques audio utilisés par Python ne sont pas nécessairement transférables. Utiliser des identifiants durables lorsque disponibles et demander une nouvelle sélection en cas d'ambiguïté.

Les journaux peuvent être stockés dans :

`%LOCALAPPDATA%\SmartCon\Logs`

Prévoir une rotation des fichiers de logs.

# 9. Distribution Windows

Deux versions sont attendues.

## A. Installateur classique

Créer un installateur Windows qui :

- Installe SmartCon.
- Gère les dépendances nécessaires.
- Configure WebView2 selon les besoins.
- Propose éventuellement le démarrage avec Windows.
- Crée les raccourcis nécessaires.
- Permet une désinstallation propre.

## B. Version portable

Créer une archive ZIP permettant de lancer SmartCon sans installation classique.

La version portable doit conserver les fonctionnalités essentielles.

Préciser les éventuelles limitations concernant le démarrage automatique Windows.

## Validation

Tester sur un PC qui ne possède pas :

- Python.
- Rust.
- Node.js.
- Les outils de développement.

Vérifier également les bibliothèques natives requises par FFmpeg et WASAPI.

Ne pas supposer que WebView2 est toujours installé : définir une stratégie d'installation adaptée, y compris pour les environnements hors ligne si nécessaire.

# 10. Critères de validation avant abandon de Python

La migration ne sera considérée comme terminée que lorsque :

- Toutes les fonctionnalités existantes sont validées.
- Les appels fonctionnent dans les deux sens.
- Le microphone fonctionne.
- Les médias stéréo fonctionnent.
- Les transitions audio sont fiables.
- La connexion USB est stable.
- Les téléphones sont correctement gérés.
- Le System Tray fonctionne correctement.
- Le popup peut être fermé et rouvert sans interrompre l'audio.
- Le démarrage Windows fonctionne.
- L'arrêt libère correctement les ressources.
- L'installation et la version portable fonctionnent.
- La latence et la qualité audio sont satisfaisantes.
- Aucun problème de croissance mémoire anormale n'est constaté sur une session prolongée.

Comparer les consommations mémoire et CPU avec la version Python, en incluant les processus WebView2.

La réduction mémoire est un objectif à mesurer, pas un gain garanti.

Conserver la version Python comme solution de retour jusqu'à validation complète.

# 11. Organisation du travail avec Claude Code

## Première mission : audit uniquement

Ne commence pas directement par réécrire le code.

Commence par :

1. Explorer l'ensemble du dépôt.
2. Lire les README et documentations existantes.
3. Analyser les fichiers Python.
4. Analyser le firmware ESP32.
5. Identifier les fonctionnalités implémentées et celles qui ne le sont pas.
6. Comparer le protocole actuel avec les descriptions disponibles.
7. Identifier les dépendances et risques de migration.
8. Proposer une architecture Tauri détaillée.
9. Produire un plan de migration par étapes.

Créer :

- `docs/ARCHITECTURE_AUDIT.md`
- `docs/BASELINE.md`
- `docs/MIGRATION_PLAN.md`

Ne pas supprimer ni déplacer de fichiers durant cette première mission.

## Deuxième mission : fondations

Après validation de l'audit :

- Créer le squelette Tauri.
- Créer le frontend Svelte.
- Créer les modules Rust.
- Implémenter le System Tray.
- Créer le popup.
- Ajouter les états simulés.
- Vérifier le cycle de vie de la fenêtre.

Ne pas encore migrer le moteur audio.

## Règles impératives

- Ne jamais supposer qu'une fonctionnalité fonctionne sans vérifier le code.
- Ne pas supprimer l'ancienne application Python.
- Ne pas réécrire le firmware sans nécessité démontrée.
- Ne pas modifier le protocole sans vérifier la compatibilité.
- Ne pas introduire de dépendances inutiles.
- Ne pas faire passer les flux audio par JavaScript.
- Ne pas afficher les détails techniques dans l'interface principale.
- Ne pas modifier directement la branche principale.
- Travailler sur une branche dédiée, par exemple `feature/rust-tauri-migration`.
- Ne jamais commit ou push sans autorisation explicite.
- Documenter les décisions techniques.
- Tester chaque étape avant de passer à la suivante.

En cas de doute sur le fonctionnement existant, inspecter le code et demander une clarification plutôt que d'inventer un comportement.

# 12. Références techniques

- Tauri 2 : https://v2.tauri.app/
- Architecture Tauri : https://v2.tauri.app/concept/architecture/
- Distribution Windows : https://v2.tauri.app/distribute/windows-installer/
- Rust Windows bindings : https://github.com/microsoft/windows-rs
- CPAL : https://docs.rs/cpal/latest/cpal/
- FFmpeg Rust bindings : https://docs.rs/ffmpeg-next/latest/ffmpeg_next/

---

# INSTRUCTION FINALE À CLAUDE CODE

Tu interviens sur un projet existant et fonctionnel à différents niveaux. Ton objectif n'est pas de repartir de zéro, mais de faire évoluer SmartCon vers une application Windows moderne construite avec Rust, Tauri 2 et Svelte.

La priorité absolue est de préserver les fonctionnalités existantes, particulièrement la qualité audio, la gestion des appels et la stabilité de la connexion ESP32.

Commence par auditer le dépôt et produire les documents demandés.

Ne commence aucune migration destructive avant validation du plan.

Le résultat final doit être une application Windows discrète, accessible depuis le System Tray, avec un moteur Rust indépendant de l'ouverture de la fenêtre, une interface moderne et une installation simple.

**Architecture finale retenue : Rust + Tauri 2 + Svelte + TypeScript. Aucun C# / WPF.**
