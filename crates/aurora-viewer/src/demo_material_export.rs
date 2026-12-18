//! Offline object of the material export scenario (AURORA_DEMO_MATERIAL_EXPORT):
//! a painted cube whose faces use the demo's PBR materials. Another resident
//! created and owns it, so exporting its materials proves the export asks
//! neither the creator nor the owner. The materials are already in the scene's
//! material store, so they resolve without a fetch.

use super::*;
use aurora_net::inventory::InvItem;

pub const ROOT: u32 = 9600;

/// The resident who created and owns the cube; not us.
pub const OTHER_CREATOR: Uuid = Uuid::from_u128(0xA0E0_A6E1_0000_0000_0000_0000_0000_0E02);
/// The inventory item of the cube's materials.
pub const MATERIAL_ITEM: Uuid = Uuid::from_u128(0xA0E0_0E10_0000_0000_0000_0000_0000_0003);

/// `AURORA_DEMO_MATERIAL_EXPORT=<any>`: Export materials on the cube.
pub fn mode() -> Option<&'static str> {
    static MODE: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
    MODE.get_or_init(|| std::env::var("AURORA_DEMO_MATERIAL_EXPORT").ok()).as_deref()
}

/// `AURORA_DEMO_MATERIAL_EXPORT_FILE=<path>`: Export materials writes there
/// without the file dialog (an automated run).
pub fn file() -> Option<std::path::PathBuf> {
    std::env::var_os("AURORA_DEMO_MATERIAL_EXPORT_FILE")
        .filter(|f| !f.is_empty())
        .map(std::path::PathBuf::from)
}

/// The creator the demo simulator gives the cube.
pub fn creator(local_id: u32) -> Option<Uuid> {
    (local_id == ROOT).then_some(OTHER_CREATOR)
}

pub fn id(local_id: u32) -> Uuid {
    Uuid::from_u128(0xA0E0_0000_0000_0000_0000_0000_0000_0000 | local_id as u128)
}

/// The cube, its root at `at` (region metres).
pub fn events(at: Vec3) -> Vec<NetEvent> {
    let boxp = shape(LL_PCODE_PATH_LINE, LL_PCODE_PROFILE_SQUARE, 100, 0, 0);
    let mut o = prim(
        ROOT,
        at,
        Quat::IDENTITY,
        Vec3::splat(0.6),
        boxp,
        te([1.0, 1.0, 1.0, 1.0], 0, false, 0.0),
        ExtraParams {
            // the demo's PBR materials, already in the scene's store
            render_materials: (0..6).map(|f| (f, if f < 3 { MAT_PBR_TILES } else { MAT_PBR_SATIN[0] })).collect(),
            ..Default::default()
        },
        aurora_i18n::tr!("demo-material-export-cube"),
    );
    o.owner_id = OTHER_CREATOR;
    vec![NetEvent::ObjectUpdates {
        handle: HANDLE,
        objects: vec![o],
    }]
}

/// The materials item: another resident's work.
pub fn inventory_items(parent: Uuid) -> Vec<InvItem> {
    vec![InvItem {
        id: MATERIAL_ITEM,
        parent,
        name: "Cube materials".into(),
        asset_type: 0,
        inv_type: 0,
        asset_id: MAT_PBR_TILES,
        creator: OTHER_CREATOR,
        owner: OTHER_CREATOR,
        base_mask: 0x7fff_ffff,
        owner_mask: 0x7fff_ffff,
        next_owner_mask: 0x0008_2000,
        ..Default::default()
    }]
}
