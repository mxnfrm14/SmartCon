# Plan de migration de SmartCon vers Rust et Tauri

Date : 10 novembre 2026  
Statut : proposition de migration ; implémentation à réaliser.

## Objectifs

- Créer une interface propre et soignée avec Tauri.
- Remplacer le moteur Python par Rust pour apprendre Rust et évaluer la réduction de l’empreinte mémoire.
- Préserver la qualité et la latence actuelles, déjà satisfaisantes.
- Conserver les fonctions existantes : appels et microphone, médias stéréo, gestion des téléphones, icône de notification et démarrage Windows.
- Faciliter la mise en service avec un diagnostic de connexion USB et de pilote.

La réduction de mémoire est un objectif à mesurer, pas un gain garanti. La comparaison devra inclure le processus Rust et tous les processus WebView2 associés.

## Situation actuelle

L’application Windows utilise Python, Tkinter, pystray, pyserial, sounddevice/PortAudio et PyAV/FFmpeg. Les principaux fichiers sont :

- `pc/tray_app.py` : interface, icône de notification, configuration et cycle de vie.
- `pc/listen.py` : protocole série, lecture audio, microphone et décodage SBC.
- `pc/phone_control.py` : commandes et validation des états des téléphones.
- `pc/windows_audio.py` : intégration WASAPI et gestion des sessions audio Windows.
- `pc/build_windows.ps1` : génération de l’exécutable avec PyInstaller.

L’exécutable actuel embarque Python et les dépendances nécessaires ; Python et FFmpeg n’ont pas à être installés séparément sur le PC utilisateur. Il n’embarque pas les pilotes matériels et ne diagnostique pas leur absence : il énumère les ports COM reconnus par Windows.

## Architecture cible

```text
desktop/
├── src/                   # Interface Svelte, TypeScript et CSS
└── src-tauri/
    └── src/
        ├── protocol/      # Trames USB, checksum et validation
        ├── transport/     # Port série et cycle de connexion
        ├── audio/         # Lecture, micro, SBC et conversions
        ├── phones/        # État et commandes des téléphones
        ├── settings/      # Configuration et journaux
        ├── diagnostics/   # Identification USB et état du pilote
        └── app/           # Commandes Tauri et cycle de vie
```

Le moteur Rust possède les ressources USB et audio. L’interface transmet des commandes et reçoit des états ; les données audio ne passent pas par JavaScript. Le moteur reste actif indépendamment de la fenêtre.

Svelte avec TypeScript est le choix proposé pour l’interface. Le moteur doit pouvoir être testé sans lancer Tauri. Les commandes exposées au frontend sont limitées et validées côté Rust ; l’approbation des téléphones reste également contrôlée par le firmware.

## 1. Établir la référence actuelle

- Relever RAM et CPU au repos, pendant un appel et pendant une lecture musicale.
- Mesurer avec la fenêtre ouverte puis masquée, après stabilisation et sur une session prolongée.
- Consigner la méthode et les conditions pour reproduire la comparaison avec la version Rust.
- Documenter les scénarios actuels : appairage, appel avec micro, musique, transition musique → appel → musique, arrêt, débranchement et rebranchement USB.
- Inventorier les réglages, messages d’erreur et comportements Windows à reprendre.

**Livrable :** référence fonctionnelle et mesures comparables, incluant les versions utilisées et le matériel testé.

## 2. Initialiser Rust et Tauri

- Créer l’application dans `desktop/` et configurer la chaîne de compilation Windows.
- Ajouter une fenêtre minimale, les commandes Tauri et les notifications d’état du moteur.
- Définir les états du pont : arrêté, connexion, attente audio, appel, médias et erreur.
- Mettre en place la configuration, les journaux avec rotation et un arrêt propre.
- Prévoir des files bornées entre les tâches ; éviter les opérations bloquantes et les allocations non maîtrisées dans les callbacks audio.

**Validation :** compilation de production, lancement et fermeture sans ouverture de matériel.

## 3. Porter le protocole et le transport USB

- Reprendre les signatures `PBAUD01!`, `PBMIC01!`, `PBSBC01!` et `PBCTL01!`, les en-têtes, le checksum FNV-1a et les compteurs de séquence.
- Conserver la compatibilité avec le firmware actuel et ses limites de taille et de fréquence.
- Gérer les trames fragmentées, le bruit des journaux firmware, les erreurs de checksum et la resynchronisation.
- Reprendre les commandes et la validation stricte des états des téléphones.
- Préserver le comportement DTR/RTS qui évite la réinitialisation de la carte à l’ouverture, puis le vérifier sur le matériel.
- Gérer les écritures partielles, les délais, les erreurs USB et la libération du port.
- Conserver l’annulation de l’appairage à la fermeture normale et la désactivation des commandes après cinq secondes sans état valide.

**Validation :** reprendre les cas pertinents des tests Python, comparer les trames produites et tester la connexion sur la carte réelle. Ne jamais ouvrir le même port avec les deux applications simultanément.

**Premier jalon utilisable :** une fenêtre Tauri connectée au moteur Rust qui affiche les téléphones et permet leur gestion, avec comparaison numérique, challenge d’approbation et confirmations avant interruption d’appel.

## 4. Ajouter le diagnostic des pilotes USB

- Identifier la puce USB réelle de la carte et ses identifiants VID/PID avant de choisir un pilote.
- Interroger Windows pour distinguer, lorsque les informations le permettent, carte présente avec problème de pilote, port disponible et échec d’ouverture.
- En l’absence de périphérique détecté, afficher un diagnostic prudent : carte absente, câble ou connexion à vérifier ; ne pas conclure automatiquement à un pilote manquant.
- Proposer une installation explicite du pilote officiel adapté si son absence est confirmée.
- Choisir un paquet signé redistribuable ou un téléchargement officiel selon les conditions du fabricant ; vérifier le paquet avant installation.
- Déclencher une élévation administrateur uniquement pour l’opération qui la nécessite, puis actualiser les périphériques.
- Prévoir le refus, l’échec, l’absence de réseau et un éventuel redémarrage demandé par l’installateur.

**Validation :** essais avec pilote présent, absent ou en erreur, carte débranchée et port occupé. Le fonctionnement normal de SmartCon reste accessible sans exécution permanente en administrateur.

## 5. Porter le moteur audio

### Choix technique à valider en premier

Créer un prototype WASAPI avec les bindings Rust `windows`. Le code actuel possède des comportements précis concernant les catégories Media/Communications, les sessions et la réduction du volume des autres applications. Valider leur reproduction avant de retenir une abstraction comme CPAL.

Conserver d’abord FFmpeg pour le décodage SBC via des bindings Rust adaptés. Vérifier tôt la compilation et la distribution Windows des bibliothèques natives requises, ainsi que leurs notices et conditions de redistribution.

### Ordre de migration

1. Lecture de la voix d’appel à 8 et 16 kHz, avec adaptation à la sortie Windows.
2. Capture du microphone, conversion et transmission vers l’ESP32 uniquement pendant le flux d’appel autorisé.
3. Décodage incrémental du SBC à 44,1 et 48 kHz, puis lecture stéréo à 48 kHz.
4. Transitions entre médias et appels, récupération après perte de trames et remise à zéro des buffers.
5. Reprise de la gestion des sessions Windows, du choix explicite des périphériques et des options existantes.

Conserver initialement les paramètres de buffers et de conversion comme référence. Toute adaptation imposée par les nouvelles API doit être validée contre le comportement actuel.

**Validation :** tests du protocole et des conversions, décodage SBC fragmenté aux deux fréquences, essais matériels à chaque étape et session prolongée. Vérifier la latence, les coupures, la croissance mémoire et le retour normal du volume Windows après un appel.

## 6. Construire l’interface définitive

- **Accueil :** état du pont, démarrer/arrêter, casque et microphone.
- **Téléphones :** téléphone actif, connexions appels/médias, appairage limité dans le temps et comparaison numérique.
- **Réglages :** port COM, options audio, démarrage Windows, démarrage du pont et accès aux journaux et diagnostics.

Prévoir une hiérarchie visuelle simple, des états de chargement et d’erreur lisibles, ainsi que la navigation au clavier et un contraste suffisant.

Reprendre l’icône de notification, son menu et l’instance unique. Fermer la fenêtre conserve le pont ; quitter libère les flux et le port COM. Tester la destruction de la fenêtre à sa fermeture et sa recréation depuis l’icône pour évaluer l’économie de mémoire. Comparer cette option avec le simple masquage avant de la retenir.

**Validation :** vérifier tous les parcours depuis la fenêtre et l’icône, avec et sans pont actif, ainsi que les ouvertures et fermetures répétées.

## 7. Préparer la distribution et la bascule

- Reprendre les réglages de `%APPDATA%\SmartCon\settings.json` avec une migration versionnée qui conserve les données existantes.
- Résoudre les périphériques audio à partir d’identifiants durables lorsque disponibles ; les indices Python ne sont pas directement transférables au moteur Rust.
- Conserver le choix explicite du casque et du micro ; demander une nouvelle sélection si la correspondance est ambiguë.
- Mettre à jour l’entrée de démarrage Windows pour pointer vers la nouvelle application, sans démarrer deux moteurs en parallèle.
- Produire un installateur Windows avec les bibliothèques natives nécessaires et une stratégie d’installation WebView2, y compris hors ligne si retenue.
- Tester sur un PC sans Python, Rust, Node.js ni outils de développement.
- Comparer RAM et CPU avec la référence, en incluant les processus WebView2.
- Conserver la version Python comme solution de retour pendant la validation et documenter la procédure de bascule.
- Mettre à jour le guide PC, l’état du projet et la note SmartCon du vault après validation de la nouvelle version.

**Critères de bascule :** fonctions existantes validées, qualité et latence satisfaisantes, absence de croissance mémoire anormale en essai prolongé, arrêt propre, installation et démarrage Windows vérifiés. Si le gain mémoire n’est pas confirmé, consigner les résultats avant de décider de la bascule.

## Ordre recommandé

1. Mesures de référence.
2. Squelette Rust/Tauri et protocole testable.
3. USB et gestion des téléphones dans une première fenêtre.
4. Diagnostic et parcours d’installation du pilote.
5. Prototype WASAPI, puis appels, microphone et médias.
6. Interface définitive et fonctionnement en arrière-plan.
7. Installateur, validation comparative et documentation.

## Références techniques

- [Architecture Tauri](https://v2.tauri.app/concept/architecture/)
- [Installateurs Windows et WebView2](https://v2.tauri.app/distribute/windows-installer/)
- [Bindings Windows pour Rust](https://github.com/microsoft/windows-rs)
- [CPAL](https://docs.rs/cpal/latest/cpal/)
- [Bindings ffmpeg-next](https://docs.rs/ffmpeg-next/latest/ffmpeg_next/)
