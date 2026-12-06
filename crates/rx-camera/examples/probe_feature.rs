//! Read-only diagnostics against a real camera: where a feature sits in the GenICam XML and in
//! the feature tree at each visibility level, plus its live state.
//!
//! `cargo run -p rx-camera --example probe_feature -- <ip> [Feature ... | --locked]`

use std::net::{Ipv4Addr, SocketAddrV4};

use rx_camera::feature_model::{build_tree, TreeNode};
use rx_camera::genicam_meta::{GenicamMeta, Visibility};

fn path_to(nodes: &[TreeNode], name: &str, path: &mut Vec<String>) -> bool {
    for n in nodes {
        path.push(n.name.clone());
        if n.name == name || path_to(&n.children, name, path) {
            return true;
        }
        path.pop();
    }
    false
}

fn main() {
    let mut args = std::env::args().skip(1);
    let ip: Ipv4Addr = args.next().expect("ip").parse().expect("ipv4");
    let mut names: Vec<String> = args.collect();
    if names.is_empty() {
        names.push("PixelFormat".into());
    }
    let cam = aravis_port::Camera::connect_addr(SocketAddrV4::new(ip, 3956)).expect("connect");
    let xml = cam.genicam_xml();
    let meta = GenicamMeta::parse(xml).expect("meta");
    if names.iter().any(|n| n == "--locked") {
        // Every feature whose pIsLocked depends on TLParamsLocked (stream must stop to write).
        let locked: Vec<&str> = meta
            .names()
            .filter(|n| meta.get(n).is_some_and(|m| m.kind != "Category"))
            .filter(|n| cam.lock_depends_on(n, "TLParamsLocked").unwrap_or(false))
            .collect();
        println!("locked by TLParamsLocked ({}): {locked:?}", locked.len());
        return;
    }
    for name in &names {
        println!("== {name}");
        let Some(m) = meta.get(name) else {
            println!("  not in the XML");
            continue;
        };
        println!(
            "  kind {} visibility {:?} access {:?}/{:?} selectors_of {:?} selects {:?}",
            m.kind,
            m.visibility,
            m.access_mode,
            m.imposed_access_mode,
            meta.selectors_of(name),
            m.selected
        );
        let cats: Vec<&str> = meta
            .names()
            .filter(|c| {
                meta.get(c)
                    .is_some_and(|n| n.features.iter().any(|f| f == name))
            })
            .collect();
        println!("  in categories {cats:?}");
        for level in [Visibility::Beginner, Visibility::Expert, Visibility::Guru] {
            let tree = build_tree(&meta, level, &|_| true);
            let mut path = Vec::new();
            let found = path_to(&tree, name, &mut path);
            println!(
                "  tree {level:?}: {}",
                if found {
                    path.join(" > ")
                } else {
                    "MISSING".into()
                }
            );
        }
        println!(
            "  available {:?} info {:?}",
            cam.is_available(name),
            cam.feature_info(name).map(|i| (
                i.kind,
                i.available,
                i.locked,
                i.entries.map(|e| e.len())
            ))
        );
        println!("  value {:?}", cam.read::<String>(name));
    }
}
