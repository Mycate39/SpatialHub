//! Intègre le logo (le même que l'icône de notification) dans spatialhub.exe, pour l'Explorateur,
//! le menu Démarrer et la barre des tâches. On écrit directement un fichier de ressources
//! Windows (.res) que l'éditeur de liens MSVC accepte tel quel : pas besoin de rc.exe.

#[path = "src/ui/icon.rs"]
#[allow(dead_code)]
mod icon;

use std::path::PathBuf;

const SIZES: [u32; 7] = [16, 20, 24, 32, 48, 64, 256];
const RT_ICON: u16 = 3;
const RT_GROUP_ICON: u16 = 14;

fn u16le(v: &mut Vec<u8>, x: u16) {
    v.extend_from_slice(&x.to_le_bytes());
}
fn u32le(v: &mut Vec<u8>, x: u32) {
    v.extend_from_slice(&x.to_le_bytes());
}

/// Image d'icône au format DIB 32 bits (BGRA, de bas en haut) + masque ET.
fn icon_image(size: u32) -> Vec<u8> {
    let rgba = icon::rgba(size, true);
    let mut v = Vec::new();
    u32le(&mut v, 40);
    u32le(&mut v, size);
    u32le(&mut v, size * 2); // hauteur XOR + ET
    u16le(&mut v, 1);
    u16le(&mut v, 32);
    for _ in 0..6 {
        u32le(&mut v, 0);
    }
    for y in (0..size).rev() {
        for x in 0..size {
            let i = ((y * size + x) * 4) as usize;
            v.extend_from_slice(&[rgba[i + 2], rgba[i + 1], rgba[i], rgba[i + 3]]);
        }
    }
    let row = size.div_ceil(32) * 4;
    v.resize(v.len() + (row * size) as usize, 0); // masque vide : l'alpha suffit
    v
}

fn resource(out: &mut Vec<u8>, kind: u16, id: u16, flags: u16, data: &[u8]) {
    u32le(out, data.len() as u32);
    u32le(out, 32);
    u16le(out, 0xFFFF);
    u16le(out, kind);
    u16le(out, 0xFFFF);
    u16le(out, id);
    u32le(out, 0); // DataVersion
    u16le(out, flags);
    u16le(out, 0); // langue neutre
    u32le(out, 0); // Version
    u32le(out, 0); // Characteristics
    out.extend_from_slice(data);
    while out.len() % 4 != 0 {
        out.push(0);
    }
}

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=src/ui/icon.rs");
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() != Ok("msvc") {
        return;
    }

    let mut res = Vec::new();
    resource(&mut res, 0, 0, 0, &[]); // entrée vide obligatoire en tête de fichier .res

    let mut group = Vec::new();
    u16le(&mut group, 0);
    u16le(&mut group, 1);
    u16le(&mut group, SIZES.len() as u16);
    for (i, &size) in SIZES.iter().enumerate() {
        let img = icon_image(size);
        let id = i as u16 + 1;
        resource(&mut res, RT_ICON, id, 0x1010, &img);
        let dim = if size >= 256 { 0 } else { size as u8 };
        group.extend_from_slice(&[dim, dim, 0, 0]);
        u16le(&mut group, 1);
        u16le(&mut group, 32);
        u32le(&mut group, img.len() as u32);
        u16le(&mut group, id);
    }
    // Groupe n° 1 : la première icône du fichier, celle qu'affiche l'Explorateur.
    resource(&mut res, RT_GROUP_ICON, 1, 0x1030, &group);

    let path = PathBuf::from(std::env::var("OUT_DIR").unwrap()).join("spatialhub-icon.res");
    std::fs::write(&path, res).expect("écriture du fichier de ressources");
    println!("cargo:rustc-link-arg-bins={}", path.display());
}
