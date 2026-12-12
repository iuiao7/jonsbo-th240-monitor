//! Embeds Windows resources (application manifest, icon, and version info) directly into a `.rsrc`
//! COFF object so MSVC and GNU toolchains build without requiring an external resource compiler.

use std::{env, fs, path::PathBuf};

const RT_ICON: u16 = 3;
const RT_GROUP_ICON: u16 = 14;
const RT_VERSION: u16 = 16;
const RT_MANIFEST: u16 = 24;
const LANG_EN_US: u16 = 0x0409;

fn main() {
    println!("cargo:rerun-if-changed=assets/app.manifest");
    println!("cargo:rerun-if-changed=assets/app.ico");
    println!("cargo:rerun-if-changed=build.rs");

    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }

    let mut resources: Vec<(u16, u16, Vec<u8>)> = Vec::new();
    resources.push((RT_MANIFEST, 1, fs::read("assets/app.manifest").expect("missing assets/app.manifest")));
    embed_ico(&mut resources, &fs::read("assets/app.ico").expect("missing assets/app.ico"));
    resources.push((RT_VERSION, 1, build_version_info()));

    let obj = build_rsrc_coff(resources);
    let out = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR")).join("resources.o");
    fs::write(&out, obj).expect("failed to write resources.o");
    println!("cargo:rustc-link-arg-bins={}", out.display());
}

fn embed_ico(res: &mut Vec<(u16, u16, Vec<u8>)>, ico: &[u8]) {
    let u16_at = |o: usize| u16::from_le_bytes([ico[o], ico[o + 1]]);
    let u32_at = |o: usize| u32::from_le_bytes(ico[o..o + 4].try_into().unwrap());

    let count = u16_at(4) as usize;
    let mut group = Vec::with_capacity(6 + count * 14);
    group.extend_from_slice(&[0, 0, 1, 0]);
    group.extend_from_slice(&(count as u16).to_le_bytes());

    for i in 0..count {
        let entry = 6 + i * 16;
        let size = u32_at(entry + 8) as usize;
        let offset = u32_at(entry + 12) as usize;
        let id = (i + 1) as u16;
        res.push((RT_ICON, id, ico[offset..offset + size].to_vec()));
        group.extend_from_slice(&ico[entry..entry + 12]);
        group.extend_from_slice(&id.to_le_bytes());
    }

    res.push((RT_GROUP_ICON, 1, group));
}

fn build_version_info() -> Vec<u8> {
    let v: Vec<u16> = env::var("CARGO_PKG_VERSION")
        .unwrap_or_else(|_| "0.1.0".into())
        .split('.')
        .map(|p| p.parse().unwrap_or(0))
        .collect();
    let (maj, min, pat) = (
        *v.first().unwrap_or(&0) as u32,
        *v.get(1).unwrap_or(&0) as u32,
        *v.get(2).unwrap_or(&0) as u32,
    );

    let mut fixed = Vec::with_capacity(52);
    for x in [
        0xFEEF04BDu32,
        0x0001_0000,
        (maj << 16) | min,
        pat << 16,
        (maj << 16) | min,
        pat << 16,
        0x3F,
        0,
        0x0004_0004,
        1,
        0,
        0,
        0,
    ] {
        fixed.extend_from_slice(&x.to_le_bytes());
    }

    let ver = format!("{maj}.{min}.{pat}.0");
    let strings: Vec<Vec<u8>> = [
        ("CompanyName", "Chuchu"),
        ("FileDescription", "JONSBO TH-240 CPU Temperature Monitor"),
        ("FileVersion", ver.as_str()),
        ("InternalName", "jonsbo-th240-monitor"),
        ("LegalCopyright", "MIT License"),
        ("OriginalFilename", "jonsbo-th240-monitor.exe"),
        ("ProductName", "JONSBO TH-240 Monitor"),
        ("ProductVersion", ver.as_str()),
    ]
    .iter()
    .map(|(k, val)| version_node(k, NodeValue::Text(val), &[]))
    .collect();

    let table = version_node("040904b0", NodeValue::None, &strings);
    let sfi = version_node("StringFileInfo", NodeValue::None, &[table]);
    let var = version_node("Translation", NodeValue::Bin(&[0x09, 0x04, 0xB0, 0x04]), &[]);
    let vfi = version_node("VarFileInfo", NodeValue::None, &[var]);
    version_node("VS_VERSION_INFO", NodeValue::Bin(&fixed), &[sfi, vfi])
}

enum NodeValue<'a> {
    None,
    Bin(&'a [u8]),
    Text(&'a str),
}

fn utf16z(s: &str) -> Vec<u8> {
    s.encode_utf16().chain([0]).flat_map(|c| c.to_le_bytes()).collect()
}

fn pad4(b: &mut Vec<u8>) {
    while b.len() % 4 != 0 {
        b.push(0);
    }
}

fn version_node(key: &str, value: NodeValue, children: &[Vec<u8>]) -> Vec<u8> {
    let (bytes, value_len, kind) = match value {
        NodeValue::None => (Vec::new(), 0u16, 1u16),
        NodeValue::Bin(b) => (b.to_vec(), b.len() as u16, 0),
        NodeValue::Text(t) => {
            let w = utf16z(t);
            let chars = (w.len() / 2) as u16;
            (w, chars, 1)
        }
    };

    let mut buf = vec![0, 0];
    buf.extend_from_slice(&value_len.to_le_bytes());
    buf.extend_from_slice(&kind.to_le_bytes());
    buf.extend_from_slice(&utf16z(key));
    pad4(&mut buf);
    buf.extend_from_slice(&bytes);
    for child in children {
        pad4(&mut buf);
        buf.extend_from_slice(child);
    }
    let len = buf.len() as u16;
    buf[0..2].copy_from_slice(&len.to_le_bytes());
    buf
}

fn build_rsrc_coff(mut res: Vec<(u16, u16, Vec<u8>)>) -> Vec<u8> {
    res.sort_by_key(|r| (r.0, r.1));
    let mut types: Vec<u16> = res.iter().map(|r| r.0).collect();
    types.dedup();

    let dir_bytes = |entries: usize| 16 + 8 * entries;
    let root_size = dir_bytes(types.len());
    let type_sizes: usize = types.iter().map(|t| dir_bytes(res.iter().filter(|r| r.0 == *t).count())).sum();
    let lang_dirs_at = root_size + type_sizes;
    let data_entries_at = lang_dirs_at + res.len() * dir_bytes(1);
    let mut data_at = data_entries_at + res.len() * 16;

    let mut sec = Vec::new();
    let w16 = |s: &mut Vec<u8>, v: u16| s.extend_from_slice(&v.to_le_bytes());
    let w32 = |s: &mut Vec<u8>, v: u32| s.extend_from_slice(&v.to_le_bytes());
    let dir_header = |s: &mut Vec<u8>, ids: usize| {
        s.extend_from_slice(&[0; 12]);
        w16(s, 0);
        w16(s, ids as u16);
    };

    dir_header(&mut sec, types.len());
    let mut type_dir = root_size;
    for t in &types {
        w32(&mut sec, *t as u32);
        w32(&mut sec, 0x8000_0000 | type_dir as u32);
        type_dir += dir_bytes(res.iter().filter(|r| r.0 == *t).count());
    }

    let mut index = 0;
    for t in &types {
        let ids: Vec<_> = res.iter().filter(|r| r.0 == *t).collect();
        dir_header(&mut sec, ids.len());
        for r in ids {
            w32(&mut sec, r.1 as u32);
            w32(&mut sec, 0x8000_0000 | (lang_dirs_at + index * dir_bytes(1)) as u32);
            index += 1;
        }
    }

    for i in 0..res.len() {
        dir_header(&mut sec, 1);
        w32(&mut sec, LANG_EN_US as u32);
        w32(&mut sec, (data_entries_at + i * 16) as u32);
    }

    let mut relocs = Vec::new();
    for r in &res {
        relocs.push(sec.len() as u32);
        w32(&mut sec, data_at as u32);
        w32(&mut sec, r.2.len() as u32);
        w32(&mut sec, 0);
        w32(&mut sec, 0);
        data_at += (r.2.len() + 7) & !7;
    }

    for r in &res {
        sec.extend_from_slice(&r.2);
        while sec.len() % 8 != 0 {
            sec.push(0);
        }
    }

    let raw_at = 20 + 40;
    let reloc_at = raw_at + sec.len();
    let sym_at = reloc_at + relocs.len() * 10;
    let reloc_count = relocs.len() as u16;

    let mut obj = Vec::new();
    w16(&mut obj, 0x8664); // IMAGE_FILE_MACHINE_AMD64
    w16(&mut obj, 1);
    w32(&mut obj, 0);
    w32(&mut obj, sym_at as u32);
    w32(&mut obj, 2);
    w16(&mut obj, 0);
    w16(&mut obj, 0);

    obj.extend_from_slice(b".rsrc\0\0\0");
    w32(&mut obj, 0);
    w32(&mut obj, 0);
    w32(&mut obj, sec.len() as u32);
    w32(&mut obj, raw_at as u32);
    w32(&mut obj, reloc_at as u32);
    w32(&mut obj, 0);
    w16(&mut obj, reloc_count);
    w16(&mut obj, 0);
    w32(&mut obj, 0x4000_0040 | 0x0030_0000);
    obj.extend_from_slice(&sec);

    for r in relocs {
        w32(&mut obj, r);
        w32(&mut obj, 0);
        w16(&mut obj, 3); // IMAGE_REL_AMD64_ADDR32NB
    }

    obj.extend_from_slice(b".rsrc\0\0\0");
    w32(&mut obj, 0);
    w16(&mut obj, 1);
    w16(&mut obj, 0);
    obj.push(3);
    obj.push(1);
    w32(&mut obj, sec.len() as u32);
    w16(&mut obj, reloc_count);
    w16(&mut obj, 0);
    w32(&mut obj, 0);
    w16(&mut obj, 0);
    obj.extend_from_slice(&[0; 4]);
    w32(&mut obj, 4);
    obj
}
