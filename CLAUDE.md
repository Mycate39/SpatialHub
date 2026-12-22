# CLAUDE.md

SpatialHub : app Windows en Rust (usage perso) qui spatialise tout le son du PC. Windows sort
dans VB-Audio Virtual Cable (« CABLE Input », idéalement en 7.1) ; l'app capture ce câble en
loopback WASAPI, applique un surround virtuel (HRTF + pièce) et joue le résultat sur la vraie
sortie. Interface : icône de notification + petite fenêtre egui. L'utilisateur parle français :
commentaires, journaux et réponses en français ; interface bilingue français/anglais (`tr!`).

## Commandes

```powershell
cargo build --release                       # binaire : target\release\spatialhub.exe
# Si SpatialHub tourne, l'exe est verrouillé : le renommer d'abord (un exe lancé peut l'être)
Rename-Item target\release\spatialhub.exe "spatialhub.old-$(Get-Date -Format yyyyMMddHHmmss).exe"
# Puis relancer : --quit ferme proprement l'instance ouverte (remet les applis en direct à zéro),
# et le lancement doit se faire dans le vrai shell (terminal), pas dans le %APPDATA% virtualisé.
.\target\release\spatialhub.exe --quit; Start-Process .\target\release\spatialhub.exe
cargo test --release                        # tests unitaires (DSP, config, classifieur)
cargo test --release diag_ild -- --ignored --nocapture   # écarts G/D et son direct/réverbéré par préréglage
cargo test --release diag_freq -- --ignored --nocapture  # réponse en fréquence casque + rugosité (son « creux »)
cargo test --release diag_grid -- --ignored --nocapture  # rugosité selon intensité / largeur / pièce
cargo test --release diag_pumping -- --ignored --nocapture  # baisse des aigus à chaque coup de basse (égaliseur)
cargo clippy --release
cargo fmt                                   # rustfmt.toml : max_width 120
.\target\release\spatialhub.exe --list-devices
.\target\release\spatialhub.exe --demo demo\spatialhub-demo-casque.wav
```

Vérifier l'interface sans toucher à la vraie config :
```powershell
$env:SPATIALHUB_DATA_DIR = "<dossier temporaire>"; .\target\release\spatialhub.exe --screenshot "<dossier>\ui.png"
```
`SPATIALHUB_SCREENSHOT_DELAY_MS` allonge le délai avant la capture (2500 ms par défaut).
`--screenshot` ignore l'instance unique : la capture tourne à côté de l'app ouverte.
`--source haut-parleurs --output casque` permet de faire tourner un vrai flux sans VB-Cable
(loopback des haut-parleurs vers le casque). La version release n'a pas de console
(`windows_subsystem`) : utiliser la version debug pour voir les journaux, ou le fichier
`spatialhub.log` du dossier de données.

## Architecture

- `src/dsp/` — traitement pur, sans Windows, testé unitairement.
  - `hrtf.rs` HRIR synthétiques (Brown & Duda), égaliseur de timbre à phase minimale.
  - `room.rs` BRIR par canal : direct + réflexions de sources images (ordre ≤ 2), mélange
    avec la réduction stéréo selon l'intensité (calé sur l'oreille la plus proche, sinon creux
    dans le spectre), graves sous 120 Hz laissés en stéréo d'origine (Linkwitz-Riley 4),
    normalisation sur le canal avant gauche.
  - `convolver.rs` convolution partitionnée uniforme (overlap-save), échange de filtres à chaud
    avec fondu d'un bloc.
  - `engine.rs` chaîne complète (analyse, chemin sec retardé, convolution, FDN, diaphonie,
    sonie, fondu marche/arrêt, limiteur) ; `LiveParams` = atomiques modifiables en direct ;
    `spawn_builder` reconstruit les filtres dans un fil à part.
  - `resampler.rs` sinc polyphasé à rapport variable (dérive d'horloge / conversion de fréquence).
  - `reverb.rs` FDN 8 lignes, `xtc.rs` annulation de diaphonie, `dynamics.rs` limiteur + sonie
    + limiteur des graves seuls (< 150 Hz, plafond -4 dB, avant le limiteur général : sinon
    chaque coup de basse baisse aussi les aigus),
    `eq.rs` égaliseur 3 bandes (gains lissés, appliqué après le fondu marche/arrêt),
    `bass.rs` basses « franches » après l'égaliseur (bosse 60/80 Hz, creux 250 Hz, sans baisse
    générale : une marge de -5 dB était entendue comme « ça enlève les aigus », harmoniques 2-3 par Tchebychev pour petites enceintes sans caisson, filtrées
    en ordre 4 sinon ça grésille, renfort selon le volume de sortie), réglage par sortie
    (`config.bass`) ; `diag_bass_quality` mesure vraies basses et grésillement,
    `analysis.rs` mesures pour la détection de contenu, `layout.rs` masques de canaux.
- `src/audio/` — Windows.
  - `devices.rs` MMDevice (noms, type casque/enceintes, format de mixage).
  - `wasapi.rs` fils de capture (loopback) et de lecture (évènement, AUTOCONVERTPCM, repli sur
    le format de mixage).
  - `routing.rs` « applis en direct » : sortie par application via la fabrique WinRT interne
    `Windows.Media.Internal.AudioPolicyConfig` (non documentée, emplacement 25 de la vtable),
    remise à zéro à l'arrêt (d'où le `join` du fil dans `AudioService::stop`).
  - `volume.rs` le volume de Windows règle le câble (capturé avant volume) : volume et muet
    recopiés câble <-> vraie sortie par le superviseur (au départ : sortie -> câble).
  - `pipeline.rs` côté lecture : file rtrb → rééchantillonneur → moteur par blocs → tampon.
  - `mod.rs` superviseur (toutes les 100 ms) : choix des périphériques, (re)démarrage des flux,
    application de la config, état pour l'interface.
- `src/auto/` — préréglage automatique, dans l'ordre : jeu au premier plan (`foreground.rs`, chemins
  de jeux, plein écran), appli d'où vient principalement le son (`source.rs`, vote sur ~3 s des
  vumètres de session lus par `routing.rs`), autre appli connue au premier plan, puis contenu
  (`content.rs`, vote lissé). Applis connues : `config.app_rules`, puis `routing::MUSIC_APPS`.
- `src/ui/` — fenêtre egui (`mod.rs`), icône dessinée par le code, menu de notification, PNG.
- `src/hotkey.rs` raccourci global (RegisterHotKey, fil à part avec sa boucle de messages) qui bascule
  casque/enceintes pour la sortie en cours, et indicateur GDI à l'écran (`--osd-test`), aussi
  affiché quand le préréglage appliqué change (minuterie du fil, 400 ms).
- `build.rs` écrit à la main un `.res` (icône multi-tailles tirée de `src/ui/icon.rs`) passé à
  l'éditeur de liens MSVC : pas de rc.exe ni de dépendance de compilation.
- `src/config.rs` réglages TOML dans `%APPDATA%\SpatialHub` ; `autostart.rs` clé Run + instance unique
  (`--after-update` attend jusqu'à 20 s que l'ancienne instance se ferme).
- `src/i18n.rs` langue de l'interface (français si Windows l'est, anglais sinon ; `SPATIALHUB_LANG`
  l'impose) et macro `tr!("français", "English")`.
- `src/update.rs` mises à jour : API GitHub `releases/latest` (WinInet), asset `spatialhub.exe`
  vérifié (taille, `MZ`, SHA-256 du champ `digest`), exe en cours renommé en `.old.exe`, nouveau mis
  en place puis relancé avec `--after-update` ; `diag_update` (ignoré) teste contre le vrai GitHub.

## Règles importantes

- **Textes affichés** (fenêtre, menu, indicateur, messages d'état et d'erreur montrés à
  l'utilisateur) : toujours bilingues avec `tr!`. Journaux et commentaires restent en français.
- **Publier une version** (seulement à la demande) : monter `version` dans `Cargo.toml`, pousser,
  compiler l'exe à part sans chemins personnels (`CARGO_ENCODED_RUSTFLAGS` avec
  `--remap-path-prefix` du profil et du projet + `-Clink-arg=/PDBALTPATH:spatialhub.pdb`,
  `--target-dir` hors du projet), vérifier qu'il ne contient pas le nom du profil, puis
  `gh release create vX.Y.Z "<exe>#spatialhub.exe"` : l'asset doit s'appeler `spatialhub.exe`.

- **Fil audio** (`Pipeline::render`, `Engine::process`) : pas d'allocation après le démarrage,
  pas de verrou bloquant (seulement `try_lock`), pas de journal.
- **COM** : ne jamais initialiser COM (MTA) sur le fil principal — winit y fait `OleInitialize`
  et plante avec `RPC_E_CHANGED_MODE`. Tout appel MMDevice se fait dans un fil à part.
- Les objets COM ne sont pas `Send` : chaque fil crée les siens.
- Police egui par défaut : pas de « → », « ≈ », « − » (carrés vides). Utiliser `>`, `~`, `-`.
- Les chemins du profil contiennent espaces et accents (ex. `C:\Users\Prénom Nom`) : toujours
  les citer en entier.
- API récentes : eframe/egui 0.38 (`App::ui(&mut self, ui, frame)` + `App::logic`), windows
  0.101, tray-icon 0.28. En cas de doute, lire les sources dans `~\.cargo\registry\src`.
- La fenêtre est cachée/affichée par `ShowWindow` (HWND récupéré via raw-window-handle) pour
  rester vivante dans la zone de notification ; fermer = cacher. L'app démarre cachée
  (`--window` pour ouvrir la fenêtre) ; une seconde instance montre la fenêtre de la première.
  eframe affiche toujours la fenêtre après la première image (`with_visible(false)` ignoré) :
  elle est masquée par DWM (`DWMWA_CLOAK`) puis cachée à la 2e image (`hide_at_start`).
