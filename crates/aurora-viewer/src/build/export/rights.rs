// Original copyright notices of the code this file ports or follows, from the
// Second Life viewer and Firestorm sources (indra/):
//   llfilesystem/lldir.cpp, llfilesystem/lldir.h,
//   newview/llinventoryfunctions.cpp, newview/llinventoryfunctions.h,
//   newview/llmeshrepository.cpp, newview/llmeshrepository.h,
//   llinventory/llpermissions.cpp, llinventory/llpermissions.h,
//   newview/llselectmgr.cpp, newview/llselectmgr.h
//     Copyright (C) 2010-2026, Linden Research, Inc.
//     originally LGPL 2.1 only
//   newview/daeexport.cpp
//     Copyright (C) 2013 Latif Khalifa
//     Authors: Latif Khalifa, Cinder Biscuits
//     originally LGPL 2.1 or later
//   newview/fsexportperms.cpp
//     Copyright (C) 2013 Cinder Biscuits
//     Authors: Cinder Biscuits
//     originally LGPL 2.1 or later
// Firestorm's changes to these sources: Copyright (C) The Phoenix Firestorm
// Project, Inc. Translated to Rust and modified by the Aurora Viewer
// contributors from October 2026 on (dates in the Git history). LGPL 2.1 code
// is distributed here under GPL-3.0-or-later.
// See NOTICE.md.

//! Which prims and textures of a selection may be written to a Collada or
//! OBJ file. Port of FSExportPermsCheck::canExportNode
//! (indra/newview/fsexportperms.cpp, Cinder Biscuits, LGPL 2.1) and of the
//! texture check of DAESaver::updateTextureInfo
//! (indra/newview/daeexport.cpp, Latif Khalifa and Cinder Biscuits, LGPL
//! 2.1).
//!
//! Modified for the Aurora Viewer: anyone may export anything. Every prim
//! and every texture of the selection is written to the file, whatever the
//! grid, the permissions, or who created or owns the prim. The original
//! rules — ownership on Second Life, the Export bit on OpenSim with
//! "ExportSupported", the mesh header's creator, the sculpt map's J2C
//! comment's uploader, and each inventory item's own `asset_export_allowed`
//! — are no longer consulted.
//! - A texture's file name still comes from the first inventory item
//!   holding the asset (sorted by name then id so the name is stable), or
//!   "texture" when no item holds it. The blank texture is never written.

use crate::world::inventory::Inventory;
use crate::world::inventory::actions::ExportGrid;
use aurora_net::inventory::InvItem;
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

/// What the rule reads of a prim (LLSelectNode's mPermissions and the
/// object itself). Kept for the callers' records; the permissive rule no
/// longer reads it.
#[derive(Debug, Clone, PartialEq)]
pub struct PrimFacts {
    pub creator: Uuid,
    pub owner: Uuid,
    pub owner_mask: u32,
    pub everyone_mask: u32,
    pub group_owned: bool,
    pub shape: Shape,
}

/// The prim's geometry. Kept for the callers' records: the original rule's
/// shape checks (mesh uploader, sculpt map) no longer apply.
#[derive(Debug, Clone, PartialEq)]
pub enum Shape {
    Prim,
    /// `uploader`: the sculpt map's J2C comment, once its bytes are read.
    Sculpt {
        map: Uuid,
        uploader: Option<Uuid>,
    },
    /// `creator`: the mesh header's, once the header is read
    /// (LLMeshRepository::getCreatorFromHeader gives null before).
    Mesh {
        creator: Option<Uuid>,
    },
}

/// The inventory's items of the assets in question, gathered in one pass
/// (LLAssetIDMatches over the whole inventory, Trash and Library included):
/// the window reads the rule several times a second, and an inventory holds
/// tens of thousands of items.
#[derive(Clone)]
pub struct Context<'a> {
    /// By asset, by name then id so that the file name taken from the first
    /// one does not change between runs.
    by_asset: HashMap<Uuid, Vec<&'a InvItem>>,
}

impl<'a> Context<'a> {
    /// The context for the textures and sculpt maps `assets`. `agent` and
    /// `grid` are no longer read — anyone may export anything — but they
    /// stay in the signature so the callers do not change.
    pub fn new(_agent: Uuid, _grid: ExportGrid, inventory: &'a Inventory, assets: &HashSet<Uuid>) -> Self {
        let mut by_asset: HashMap<Uuid, Vec<&InvItem>> = HashMap::new();
        if !assets.is_empty() {
            for item in inventory.items.values().filter(|i| assets.contains(&i.asset_id)) {
                by_asset.entry(item.asset_id).or_default().push(item);
            }
        }
        for items in by_asset.values_mut() {
            items.sort_by(|a, b| a.name.cmp(&b.name).then(a.id.cmp(&b.id)));
        }
        Self { by_asset }
    }

    fn items_of(&self, asset: Uuid) -> &[&'a InvItem] {
        self.by_asset.get(&asset).map_or(&[], Vec::as_slice)
    }
}

/// Whether the prim may be exported: it always may, whatever the grid, the
/// permissions, or who created or owns the prim (canExportNode with `dae`:
/// a mesh may go to a Collada file, never to a backup).
pub fn prim(_cx: &Context, _p: &PrimFacts) -> bool {
    true
}

/// The name a texture is written under: the first item holding it, its name
/// made safe for a file (getScrubbedFileName, spaces to underscores), or
/// "texture" when no item holds it. `uploader` is the texture's J2C comment,
/// when read, and is no longer consulted.
pub fn texture(cx: &Context, id: Uuid, _uploader: Option<Uuid>) -> Option<String> {
    if id.is_nil() || id == aurora_prim::te::BLANK_TEXTURE {
        return None;
    }
    Some(
        cx.items_of(id)
            .first()
            .map_or_else(|| "texture".to_string(), |i| file_stem(&i.name)),
    )
}

/// LLDir::getScrubbedFileName, then spaces to underscores: a name every
/// file system takes. An empty result becomes "texture".
pub fn file_stem(name: &str) -> String {
    const ILLEGAL: &[char] = &['\\', '/', ':', '*', '?', '"', '<', '>', '|'];
    let stem: String = name
        .trim()
        .chars()
        .map(|c| if ILLEGAL.contains(&c) || c.is_control() { '_' } else { c })
        .map(|c| if c == ' ' { '_' } else { c })
        .collect();
    let stem = stem.trim_matches('.').to_owned();
    if stem.is_empty() { "texture".into() } else { stem }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::world::inventory::actions::{EXPORT, FULL};

    const ME: Uuid = Uuid::from_u128(0xA1);
    const OTHER: Uuid = Uuid::from_u128(0xB2);
    const LIBRARY: Uuid = Uuid::from_u128(0xC3);
    const MAP: Uuid = Uuid::from_u128(0x5C);
    const SL: ExportGrid = ExportGrid::SecondLife;
    const OS_EXPORT: ExportGrid = ExportGrid::OpenSim { export_supported: true };
    const OS_DENIED: ExportGrid = ExportGrid::OpenSim { export_supported: false };

    fn facts(creator: Uuid, owner: Uuid, shape: Shape) -> PrimFacts {
        PrimFacts {
            creator,
            owner,
            owner_mask: FULL,
            everyone_mask: 0,
            group_owned: false,
            shape,
        }
    }

    fn cx(grid: ExportGrid, inventory: &Inventory) -> Context<'_> {
        let assets = inventory.items.values().map(|i| i.asset_id).collect();
        Context::new(ME, grid, inventory, &assets)
    }

    fn inventory(items: Vec<InvItem>) -> Inventory {
        let mut inv = Inventory {
            owner: ME,
            ..Default::default()
        };
        for item in items {
            inv.items.insert(item.id, item);
        }
        inv
    }

    fn item(
        n: u128,
        name: &str,
        asset: Uuid,
        owner: Uuid,
        creator: Uuid,
        owner_mask: u32,
        everyone_mask: u32,
        group_owned: bool,
    ) -> InvItem {
        InvItem {
            id: Uuid::from_u128(n),
            name: name.into(),
            asset_id: asset,
            owner,
            creator,
            owner_mask,
            everyone_mask,
            group_owned,
            ..Default::default()
        }
    }

    #[test]
    fn anyone_exports_anything_on_any_grid() {
        let inv = inventory(vec![]);
        for grid in [SL, OS_EXPORT, OS_DENIED] {
            let c = cx(grid, &inv);
            assert!(prim(&c, &facts(ME, ME, Shape::Prim)), "our own work");
            assert!(prim(&c, &facts(OTHER, OTHER, Shape::Prim)), "bought, no permissions");
            assert!(prim(&c, &facts(ME, OTHER, Shape::Prim)), "made by us, someone else's now");
            assert!(prim(&c, &facts(OTHER, ME, Shape::Prim)), "someone else's made, ours now");
            let mut group = facts(ME, ME, Shape::Prim);
            group.group_owned = true;
            assert!(prim(&c, &group), "deeded to a group");
            assert!(
                prim(&c, &facts(ME, ME, Shape::Mesh { creator: Some(OTHER) })),
                "someone else's mesh"
            );
            assert!(prim(&c, &facts(ME, ME, Shape::Mesh { creator: None })), "header not read yet");
            assert!(
                prim(
                    &c,
                    &facts(
                        ME,
                        ME,
                        Shape::Sculpt {
                            map: MAP,
                            uploader: Some(OTHER)
                        }
                    )
                ),
                "someone else uploaded the map"
            );
            assert!(
                prim(&c, &facts(ME, ME, Shape::Sculpt { map: MAP, uploader: None })),
                "no comment, no item"
            );
        }
        // even before the login, with a nil agent
        let nobody = Context::new(Uuid::nil(), SL, &inv, &HashSet::new());
        assert!(prim(&nobody, &facts(Uuid::nil(), Uuid::nil(), Shape::Prim)), "before the login");
    }

    #[test]
    fn any_texture_is_written_under_the_first_item_that_holds_it() {
        let tex = Uuid::from_u128(0x7E);
        for grid in [SL, OS_EXPORT, OS_DENIED] {
            let inv = inventory(vec![item(1, "My wood", tex, OTHER, OTHER, FULL | EXPORT, 0, false)]);
            let c = cx(grid, &inv);
            assert_eq!(texture(&c, tex, None).as_deref(), Some("My_wood"));
            assert_eq!(texture(&c, tex, Some(ME)).as_deref(), Some("My_wood"), "the comment is ignored");
        }
        // even a Library item's texture is written
        let lib = item(2, "Library wood", tex, LIBRARY, LIBRARY, FULL | EXPORT, 0, false);
        let inv = inventory(vec![lib]);
        assert_eq!(texture(&cx(SL, &inv), tex, None).as_deref(), Some("Library_wood"));
    }

    #[test]
    fn a_texture_with_no_item_still_gets_a_name() {
        let tex = Uuid::from_u128(0x7E);
        let empty = inventory(vec![]);
        for grid in [SL, OS_EXPORT, OS_DENIED] {
            let c = cx(grid, &empty);
            assert_eq!(texture(&c, tex, None).as_deref(), Some("texture"));
        }
        assert_eq!(texture(&cx(SL, &empty), Uuid::nil(), None), None, "no id");
        let blank = inventory(vec![item(1, "Blank", aurora_prim::te::BLANK_TEXTURE, ME, ME, FULL, 0, false)]);
        assert_eq!(
            texture(&cx(SL, &blank), aurora_prim::te::BLANK_TEXTURE, Some(ME)),
            None,
            "never the blank texture"
        );
    }

    #[test]
    fn the_first_item_by_name_gives_the_file_name() {
        let tex = Uuid::from_u128(0x7E);
        let inv = inventory(vec![
            item(2, "zebra", tex, ME, OTHER, FULL, 0, false),
            item(1, "apple", tex, ME, ME, FULL, 0, false),
        ]);
        assert_eq!(texture(&cx(SL, &inv), tex, None).as_deref(), Some("apple"));
    }

    #[test]
    fn file_stems_are_safe_on_every_system() {
        assert_eq!(file_stem("Old wood: dark/light"), "Old_wood__dark_light");
        assert_eq!(file_stem("  ..  "), "texture");
        assert_eq!(file_stem("a\u{7}b"), "a_b");
        assert_eq!(file_stem("..hidden."), "hidden");
    }
}
