// En version finale, pas de fenêtre console.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

#[macro_use]
mod i18n;
mod audio;
mod auto;
mod autostart;
mod config;
mod demo;
mod dsp;
mod hotkey;
mod logger;
mod ui;
mod update;

use std::path::PathBuf;

const HELP: &str = "SpatialHub — son spatial pour Windows

Utilisation : spatialhub [options]

  (sans option)        démarre en arrière-plan, dans la zone de notification
                       (relancer l'app alors qu'elle tourne ouvre sa fenêtre)
  --window             démarre avec la fenêtre de réglages ouverte
  --quit               fait quitter proprement l'instance ouverte (code 0 si elle s'est arrêtée)
  --list-devices       liste les sorties audio
  --demo [fichier]     génère une démo binaurale (WAV) à écouter au casque
  --demo-speakers [f]  même chose, rendu pour enceintes
  --source <texte>     utilise comme source la sortie dont le nom contient <texte>
  --output <texte>     utilise comme sortie le périphérique dont le nom contient <texte>
  --osd-test casque|enceintes|film|musique|jeu  affiche l'indicateur du raccourci (test)
  --verbose            journal détaillé
";

const HELP_EN: &str = "SpatialHub — spatial sound for Windows

Usage: spatialhub [options]

  (no option)          starts in the background, in the notification area
                       (launching the app again while it runs opens its window)
  --window             starts with the settings window open
  --quit               cleanly quits the running instance (exit code 0 if it stopped)
  --list-devices       lists the audio outputs
  --demo [file]        writes a binaural demo (WAV) to listen to with headphones
  --demo-speakers [f]  same, rendered for speakers
  --source <text>      uses as source the output whose name contains <text>
  --output <text>      uses as output the device whose name contains <text>
  --osd-test casque|enceintes|film|musique|jeu  shows the shortcut indicator (test)
  --verbose            detailed log
";

fn attach_console() {
    unsafe {
        use windows::Win32::System::Console::{ATTACH_PARENT_PROCESS, AttachConsole};
        let _ = AttachConsole(ATTACH_PARENT_PROCESS);
    }
}

fn arg_value(args: &[String], flag: &str) -> Option<String> {
    let i = args.iter().position(|a| a == flag)?;
    args.get(i + 1).filter(|a| !a.starts_with("--")).cloned()
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let has = |f: &str| args.iter().any(|a| a == f);
    logger::init(has("--verbose"));

    if has("--help") || has("-h") {
        attach_console();
        print!("{}", tr!(HELP, HELP_EN));
        return;
    }

    if has("--list-devices") {
        attach_console();
        audio::devices::com_init();
        match audio::devices::list_render_devices() {
            Ok(list) => {
                let default = audio::devices::default_render_id();
                for d in list {
                    println!(
                        "{} {:<50} {:?}{}{} — {} canaux, {} Hz",
                        if default.as_deref() == Some(d.id.as_str()) { "*" } else { " " },
                        d.name,
                        d.form_factor,
                        if d.is_cable { " [câble]" } else { "" },
                        if d.is_virtual && !d.is_cable { " [virtuel]" } else { "" },
                        d.channels,
                        d.sample_rate
                    );
                }
            }
            Err(e) => eprintln!("erreur : {e}"),
        }
        return;
    }

    for flag in ["--demo", "--demo-speakers"] {
        if has(flag) {
            attach_console();
            let speakers = flag == "--demo-speakers";
            let path = arg_value(&args, flag).map(PathBuf::from).unwrap_or_else(|| {
                PathBuf::from(if speakers { "spatialhub-demo-enceintes.wav" } else { "spatialhub-demo.wav" })
            });
            match demo::render(&path, speakers) {
                Ok(()) => println!("démo écrite dans {}", path.display()),
                Err(e) => eprintln!("erreur : {e}"),
            }
            return;
        }
    }

    // Affiche l'indicateur Casque/Enceintes sans rien changer (vérification visuelle).
    if let Some(what) = arg_value(&args, "--osd-test") {
        attach_console();
        let osd = hotkey::Osd::from_arg(&what);
        if let Some((x, y, w, h)) = hotkey::demo_osd(osd, 2500) {
            log::info!("indicateur affiché en x={x} y={y} l={w} h={h}");
        }
        return;
    }

    if has("--quit") {
        let ok = autostart::request_quit();
        log::info!("{}", if ok { "SpatialHub s'est arrêté" } else { "aucune instance à arrêter" });
        std::process::exit(if ok { 0 } else { 1 });
    }

    // Les captures de test tournent à côté d'une instance déjà ouverte.
    // Après une mise à jour, l'ancienne version finit de se fermer : on l'attend.
    let wait = if has("--after-update") { std::time::Duration::from_secs(20) } else { std::time::Duration::ZERO };
    if !has("--screenshot") && !autostart::claim_single_instance(wait) {
        log::info!("SpatialHub tourne déjà");
        return;
    }

    let mut cfg = config::Config::load();
    // Choix de périphériques par nom depuis la ligne de commande. COM est initialisé dans un
    // fil à part : le fil principal doit rester libre pour l'OLE de la fenêtre.
    let by_name = |needle: &str| {
        let needle = needle.to_lowercase();
        std::thread::spawn(move || {
            audio::devices::com_init();
            audio::devices::list_render_devices()
                .ok()?
                .into_iter()
                .find(|d| d.name.to_lowercase().contains(&needle))
                .map(|d| d.id)
        })
        .join()
        .ok()
        .flatten()
    };
    if let Some(n) = arg_value(&args, "--source") {
        cfg.source_device = by_name(&n);
        log::info!("source imposée : {n} → {:?}", cfg.source_device);
    }
    if let Some(n) = arg_value(&args, "--output") {
        cfg.output_device = by_name(&n);
        log::info!("sortie imposée : {n} → {:?}", cfg.output_device);
    }

    log::info!("démarrage de SpatialHub {}", env!("CARGO_PKG_VERSION"));
    update::cleanup_later();
    let hotkey_spec = cfg.hotkey.clone();
    let service = audio::AudioService::start(cfg);
    hotkey::spawn(service.shared.clone(), hotkey_spec);
    // Arrière-plan par défaut (`--tray`, ancien nom, reste accepté) ; la capture a besoin de la fenêtre.
    let start_hidden = !has("--window") && !has("--screenshot");
    if let Err(e) = ui::run(service, start_hidden, arg_value(&args, "--screenshot").map(PathBuf::from)) {
        log::error!("interface : {e}");
    }
}
