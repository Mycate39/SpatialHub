# SpatialHub

*[English version](README.md)*

Son spatial (surround virtuel 7.1) pour **tout le son de Windows**, au casque comme sur enceintes,
avec des réglages simples : trois préréglages, trois curseurs et un mode automatique.

```
Jeux, films, musique ──► CABLE Input (VB-Audio, 7.1) ──► SpatialHub ──► ton casque / tes enceintes
                          (sortie par défaut de Windows)    HRTF + pièce virtuelle
```

## Installation (une seule fois)

1. **Installer VB-Audio Virtual Cable** (gratuit) depuis le site officiel :
   <https://vb-audio.com/Cable/>. Décompresse l'archive, lance `VBCABLE_Setup_x64.exe`
   en administrateur, puis **redémarre le PC**.
2. **Passer le câble en 7.1** : touche Windows, tape `mmsys.cpl` › onglet *Lecture* ›
   *CABLE Input* › *Configurer* › **7.1 Surround** › Suivant jusqu'au bout.
   (Sans cette étape, tout marche quand même, mais le son reste stéréo à l'entrée.)
   Dans *Propriétés* › *Avancé*, choisis aussi **48000 Hz** : 192 kHz marche, mais demande
   environ 8 fois plus de calcul pour un résultat identique à l'oreille.
3. **Envoyer le son de Windows dans le câble** : Paramètres › Système › Son ›
   Sortie › **CABLE Input**.
4. **Télécharger SpatialHub** : prends `spatialhub.exe` dans la dernière version de la page
   [Releases](https://github.com/Mycate39/SpatialHub/releases) et lance-le (Windows 10/11,
   64 bits). Windows SmartScreen peut avertir au premier lancement (exe non signé) :
   *Informations complémentaires* › *Exécuter quand même*.

   Ou **compiler soi-même** (avec [Rust](https://rustup.rs)) :
   ```powershell
   cargo build --release
   ```
   ```powershell
   .\target\release\spatialhub.exe
   ```
   L'exécutable est autonome : tu peux copier `target\release\spatialhub.exe` où tu veux.

SpatialHub choisit tout seul ta vraie sortie (le casque en priorité) et l'indique dans la fenêtre.

> ⚠️ Quand SpatialHub est fermé, Windows envoie toujours le son dans le câble : tu n'entends plus
> rien. Relance SpatialHub, ou remets ta vraie sortie par défaut dans les paramètres son.
> Coche « Lancer SpatialHub avec Windows » (section *Avancé*) pour ne plus y penser.

## Utilisation

- **Démarrage en arrière-plan** : SpatialHub se lance sans fenêtre, seulement son icône près de
  l'horloge. Le relancer (menu Démarrer) alors qu'il tourne ouvre la fenêtre.
- **Icône près de l'horloge** : clic gauche = afficher/cacher la fenêtre ; clic droit = menu
  (activer/désactiver, préréglage, quitter). Fermer la fenêtre la cache seulement.
- **Interrupteur** en haut à droite : coupe l'effet (le son continue, en stéréo normale).
- **Préréglages** : *Film*, *Musique*, *Jeu*, ou **Auto** qui choisit à ta place :
  1. un jeu au premier plan (jeu Steam, plein écran…) › Jeu ;
  2. sinon l'application d'où vient principalement le son, même en arrière-plan (AirPlay2Win ou
     Spotify › Musique, VLC › Film…), puis l'application connue au premier plan ;
  3. sinon d'après le son lui-même (dialogues, son multicanal, impacts…), avec quelques
     secondes de recul pour ne pas changer sans arrêt.
  Si une application est prise à tort pour un jeu, le bouton « Ne pas tenir compte de… »
  sous les préréglages la fait ignorer (liste dans *Avancé*).
- **Curseurs** (ils modifient le préréglage affiché, et sont mémorisés) :
  - *Intensité* : 0 % = stéréo normale, 100 % = spatialisation complète ;
  - *Pièce* : de la petite pièce mate à la grande salle ;
  - *Largeur* : écartement des sons devant toi.
- **Sortie** : périphérique (automatique ou au choix) et mode *Casque* / *Enceintes*
  (automatique selon le type de périphérique déclaré par Windows). Une prise jack s'appelle
  toujours « Casque », quoi qu'on y branche : choisis alors le mode à la main. Le choix est
  mémorisé pour cette sortie, et se change aussi d'un clic droit sur l'icône
  (« Sortie : casque » / « Sortie : enceintes ») ou avec **Ctrl + Win + Alt + C**, qui
  affiche un petit indicateur en bas de l'écran. Le raccourci se change dans `config.toml`
  (clé `hotkey`, ex. `"Ctrl+Alt+F9"`), pris en compte au redémarrage.
- **Volume de Windows** : le curseur et les touches de volume règlent le câble virtuel ;
  SpatialHub recopie ce volume (et le muet) sur ta vraie sortie, dans les deux sens. Au
  lancement, c'est le volume de la vraie sortie qui sert de départ. Se désactive dans *Avancé*.
- **Niveau automatique** : garde le même volume effet activé ou non, et un limiteur empêche
  toute saturation.
- **Applis en direct** (section *Sortie*) : les applis ajoutées (ex. Spotify, Deezer) sortent
  directement sur ta vraie sortie, sans effet ni égaliseur. Pratique pour écouter de la musique
  en jouant : le jeu est spatialisé, la musique reste en stéréo propre. « + Ajouter » liste les
  applis qui envoient du son en ce moment. Quand SpatialHub se ferme, elles reviennent sur la
  sortie par défaut. Si une appli ne bascule pas tout de suite, relance la lecture.
  Avec « Seulement pendant un jeu » (coché par défaut), la redirection ne se fait que quand un
  jeu est au premier plan ; 15 s après l'avoir quitté, les applis repassent par SpatialHub.
- **Indicateur de préréglage** : quand le préréglage appliqué change (Film, Musique, Jeu), une
  petite bulle l'annonce en bas de l'écran pendant 1,5 s. Se désactive dans *Avancé*.
- **Basses** (sous l'égaliseur) : basses franches et distinctes, façon enceinte intelligente :
  grave renforcé et resserré, bas-médium éclairci, et plus de basses quand le volume est bas.
  Mémorisé pour chaque sortie. En mode enceintes, coche « Caisson de basses » si la sortie a un
  caisson ; sinon SpatialHub ajoute les harmoniques des basses trop graves pour de petites
  enceintes (l'oreille reconstitue la note). Mieux vaut ce curseur que pousser les graves de
  l'égaliseur.
- **Égaliseur** : graves (~120 Hz), médiums (~1 kHz) et aigus (~6 kHz), de -12 à +12 dB.
  Commun à tous les préréglages, actif même quand le son spatial est coupé. Double-clic sur
  un curseur pour le remettre à 0, « À plat » pour tout remettre à zéro.

- **Mises à jour** : SpatialHub regarde régulièrement s'il existe une nouvelle version sur
  GitHub. Si oui, un encadré l'annonce dans la fenêtre (et une entrée apparaît en tête du menu de
  l'icône) : « Installer et redémarrer » télécharge la nouvelle version, vérifie son empreinte
  SHA-256, la met à la place de l'ancienne et relance l'app. Rien ne s'installe sans ton clic.
  Désactivable dans *Avancé*, avec un bouton « Rechercher maintenant ».
- **Langue** : l'interface est en français si Windows l'est, en anglais sinon.

Les réglages sont enregistrés dans `%APPDATA%\SpatialHub\config.toml` (avec un journal
`spatialhub.log`). La liste des applications reconnues (`app_rules`) s'y modifie à la main.

## Démo sans rien installer

```powershell
.\target\release\spatialhub.exe --demo demo\spatialhub-demo-casque.wav
```

Génère un WAV (à écouter **au casque**) où un bruit fait le tour des 7 haut-parleurs virtuels,
d'abord avec l'effet puis sans, pour comparer. `--demo-speakers` fait la même chose pour enceintes.

## Options de ligne de commande

| Option | Effet |
|---|---|
| `--window` | démarre avec la fenêtre ouverte (par défaut : en arrière-plan) |
| `--quit` | fait quitter proprement SpatialHub s'il tourne |
| `--list-devices` | liste les sorties audio (`*` = sortie par défaut) |
| `--demo [fichier]` / `--demo-speakers [fichier]` | génère la démo |
| `--source <texte>` / `--output <texte>` | impose un périphérique par son nom |
| `--screenshot <fichier.png>` | capture la fenêtre puis quitte (vérification) |
| `--verbose` | journal détaillé |

## Comment ça marche

- **Capture** : WASAPI en boucle locale (*loopback*) sur « CABLE Input ».
- **Spatialisation casque** : chaque canal devient un haut-parleur virtuel placé autour de la
  tête. Les HRTF sont calculées (modèle de tête sphérique de Brown & Duda : retard entre les
  oreilles, ombre de la tête, échos du pavillon), puis complétées par les premières réflexions
  d'une pièce virtuelle (sources images) et une réverbération légère. Un égaliseur garde un
  timbre proche de la stéréo d'origine.
- **Enceintes** : même rendu, moins de pièce, plus une annulation de diaphonie pour élargir
  la scène ; si ta sortie est un vrai système 5.1/7.1, les canaux sont envoyés directement.
- **Sortie** : WASAPI piloté par évènement, avec compensation de la dérive d'horloge entre le
  câble et la carte son. Latence totale ≈ 45 ms.

## Dépannage

- **« Câble virtuel introuvable »** : VB-Cable n'est pas installé, ou le PC n'a pas redémarré.
- **« Windows n'envoie pas son audio vers SpatialHub »** : choisis *CABLE Input* comme sortie
  par défaut (bouton dans la fenêtre).
- **Pas de son du tout** : vérifie la sortie choisie dans SpatialHub, et que ce n'est pas un
  autre périphérique virtuel.
- **Une appli (Discord, Teams…) parle dans le mauvais appareil** : dans ses réglages, choisis
  le périphérique par défaut de Windows (ou CABLE Input) comme sortie.

## Licence

[MIT](LICENSE).
