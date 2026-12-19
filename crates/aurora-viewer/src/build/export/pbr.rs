// Original copyright notices of the code this file ports or follows, from the
// Second Life viewer and Firestorm sources (indra/):
//   llprimitive/llgltfmaterial.cpp
//     Copyright (C) 2010-2026, Linden Research, Inc.
//
// New code for the Aurora Viewer; no Second Life or Firestorm source is
// ported, only the conventions of `LLGLTFMaterial`'s asset document are
// followed (indra/llprimitive/llgltfmaterial.cpp). Written at the human's
// request of 2026-12-18: any object's PBR materials may be exported as glTF
// even when the object was neither created nor owned by the user — the
// creator/owner rules of the other exports do not apply to this one (see
// TASKS.md, task `export-pbr-materials`).

//! The PBR materials of an object as one glTF document (.gltf).
//!
//! One material per unique material asset of the selection, in the order
//! found, each named by its asset UUID so tools can tell them apart. A
//! texture whose pixels are here is embedded as a PNG data URI; a texture
//! whose pixels are not keeps its asset UUID as the image URI — the same
//! convention as `aurora_assets::material::PbrMaterial::encode_asset`, so a
//! document with embedded textures reads like the viewer's own asset files.
//! Per-face transforms leave as `KHR_texture_transform`, as there.

use aurora_assets::material::{AlphaMode, PbrMaterial, TextureTransform};
use base64::Engine as _;
use serde_json::{Value, json};
use std::collections::HashMap;
use uuid::Uuid;

/// One exported material: its asset id and its full content (the base
/// material with the selection's per-face overrides applied).
pub struct MaterialEntry {
    pub id: Uuid,
    pub material: PbrMaterial,
}

/// The image entry of a texture id, pushed once and reused: a PNG data URI
/// when the pixels are here, the asset UUID otherwise.
fn image_index(id: Uuid, images: &HashMap<Uuid, Vec<u8>>, list: &mut Vec<Value>, by_id: &mut HashMap<Uuid, usize>) -> usize {
    if let Some(&index) = by_id.get(&id) {
        return index;
    }
    let uri = match images.get(&id) {
        Some(bytes) => format!("data:image/png;base64,{}", base64::engine::general_purpose::STANDARD.encode(bytes)),
        None => id.to_string(),
    };
    list.push(json!({"uri": uri}));
    let index = list.len() - 1;
    by_id.insert(id, index);
    index
}

/// One texture slot's `textureInfo`, with its transform extension when the
/// transform is not the identity.
fn texture_info(
    id: Option<Uuid>,
    transform: TextureTransform,
    images: &HashMap<Uuid, Vec<u8>>,
    list: &mut Vec<Value>,
    by_id: &mut HashMap<Uuid, usize>,
) -> Option<Value> {
    let id = id.filter(|id| !id.is_nil())?;
    let mut info = json!({"index": image_index(id, images, list, by_id)});
    if transform != TextureTransform::default() {
        info["extensions"] =
            json!({"KHR_texture_transform": {"offset": transform.offset, "scale": transform.scale, "rotation": transform.rotation}});
    }
    Some(info)
}

/// One entry's material value, with its textures' image entries pushed into
/// `list` (reused through `by_id`) and `used_transform` set when a transform
/// is not the identity. Errors on a non-finite parameter, as
/// `PbrMaterial::encode_asset` does.
pub fn material_value(
    entry: &MaterialEntry,
    images: &HashMap<Uuid, Vec<u8>>,
    list: &mut Vec<Value>,
    by_id: &mut HashMap<Uuid, usize>,
    used_transform: &mut bool,
) -> Result<Value, String> {
    let m = &entry.material;
    let finite = m
        .base_color_factor
        .iter()
        .chain(m.emissive_factor.iter())
        .chain([m.metallic_factor, m.roughness_factor, m.alpha_cutoff].iter())
        .all(|v| v.is_finite())
        && m.transforms.iter().all(|t| {
            t.offset
                .iter()
                .chain(t.scale.iter())
                .chain([t.rotation].iter())
                .all(|v| v.is_finite())
        });
    if !finite {
        return Err("nonfinite material parameter".into());
    }
    *used_transform |= m.transforms.iter().any(|t| *t != TextureTransform::default());
    let base = texture_info(
        m.base_color_texture,
        m.transforms[aurora_assets::material::TEXTURE_BASE_COLOR],
        images,
        list,
        by_id,
    );
    let normal = texture_info(
        m.normal_texture,
        m.transforms[aurora_assets::material::TEXTURE_NORMAL],
        images,
        list,
        by_id,
    );
    let mr = texture_info(
        m.metallic_roughness_texture,
        m.transforms[aurora_assets::material::TEXTURE_METALLIC_ROUGHNESS],
        images,
        list,
        by_id,
    );
    let emissive = texture_info(
        m.emissive_texture,
        m.transforms[aurora_assets::material::TEXTURE_EMISSIVE],
        images,
        list,
        by_id,
    );
    let mut pbr =
        json!({"baseColorFactor": m.base_color_factor, "metallicFactor": m.metallic_factor, "roughnessFactor": m.roughness_factor});
    if let Some(value) = base {
        pbr["baseColorTexture"] = value;
    }
    if let Some(value) = &mr {
        pbr["metallicRoughnessTexture"] = value.clone();
    }
    let mut mat = json!({"name": entry.id.to_string(), "pbrMetallicRoughness": pbr, "emissiveFactor": m.emissive_factor,
        "alphaMode": match m.alpha_mode { AlphaMode::Opaque => "OPAQUE", AlphaMode::Blend => "BLEND", AlphaMode::Mask => "MASK" },
        "alphaCutoff": m.alpha_cutoff, "doubleSided": m.double_sided});
    for (key, value) in [("normalTexture", normal), ("occlusionTexture", mr), ("emissiveTexture", emissive)] {
        if let Some(value) = value {
            mat[key] = value;
        }
    }
    Ok(mat)
}

/// `write_gltf`: the document's text. Errors on a non-finite parameter, as
/// `PbrMaterial::encode_asset` does. `generator` names the tool in the
/// document's `asset.generator`.
pub fn write_gltf(entries: &[MaterialEntry], images: &HashMap<Uuid, Vec<u8>>, generator: &str) -> Result<String, String> {
    let mut image_list: Vec<Value> = Vec::new();
    let mut by_id: HashMap<Uuid, usize> = HashMap::new();
    let mut used_transform = false;
    let mut materials: Vec<Value> = Vec::new();
    for entry in entries {
        materials.push(material_value(entry, images, &mut image_list, &mut by_id, &mut used_transform)?);
    }
    // One texture per image, pointing at its source, as encode_asset pushes.
    let textures: Vec<Value> = (0..image_list.len()).map(|index| json!({"source": index})).collect();
    let mut doc =
        json!({"asset": {"version": "2.0", "generator": generator}, "materials": materials, "images": image_list, "textures": textures});
    if used_transform {
        doc["extensionsUsed"] = json!(["KHR_texture_transform"]);
    }
    Ok(doc.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn write_gltf_embeds_png_bytes_and_keeps_uuid_uris_without_pixels() {
        let base = Uuid::from_u128(0xAA01);
        let normal = Uuid::from_u128(0xAA02);
        let mut images = HashMap::new();
        images.insert(base, vec![1u8, 2, 3, 4]);
        let material = PbrMaterial {
            base_color_texture: Some(base),
            normal_texture: Some(normal),
            ..Default::default()
        };
        let doc = write_gltf(&[MaterialEntry { id: base, material }], &images, "test").unwrap();
        let value: Value = serde_json::from_str(&doc).unwrap();
        assert_eq!(value["asset"]["version"], "2.0");
        assert_eq!(value["asset"]["generator"], "test");
        assert_eq!(value["materials"][0]["name"], base.to_string());
        assert_eq!(value["materials"][0]["pbrMetallicRoughness"]["baseColorTexture"]["index"], 0);
        let uri = value["images"][0]["uri"].as_str().unwrap();
        assert!(uri.starts_with("data:image/png;base64,"));
        let decoded = base64::engine::general_purpose::STANDARD
            .decode(uri.trim_start_matches("data:image/png;base64,"))
            .unwrap();
        assert_eq!(decoded, vec![1u8, 2, 3, 4]);
        assert_eq!(value["materials"][0]["normalTexture"]["index"], 1);
        assert_eq!(value["images"][1]["uri"], normal.to_string());
        assert_eq!(value["textures"][1]["source"], 1);
        assert!(value.get("extensionsUsed").is_none());
    }

    #[test]
    fn write_gltf_dedupes_textures_and_marks_transform_extensions() {
        let tex = Uuid::from_u128(0xBB01);
        let a = Uuid::from_u128(0xBB02);
        let b = Uuid::from_u128(0xBB03);
        let mut first = PbrMaterial {
            base_color_texture: Some(tex),
            ..Default::default()
        };
        first.transforms[aurora_assets::material::TEXTURE_BASE_COLOR] = TextureTransform {
            offset: [0.5, 0.5],
            scale: [2.0, 2.0],
            rotation: 0.0,
        };
        let second = PbrMaterial {
            base_color_texture: Some(tex),
            alpha_mode: AlphaMode::Blend,
            ..Default::default()
        };
        let doc = write_gltf(
            &[MaterialEntry { id: a, material: first }, MaterialEntry { id: b, material: second }],
            &HashMap::new(),
            "test",
        )
        .unwrap();
        let value: Value = serde_json::from_str(&doc).unwrap();
        assert_eq!(value["images"].as_array().unwrap().len(), 1);
        assert_eq!(value["images"][0]["uri"], tex.to_string());
        assert_eq!(value["extensionsUsed"], json!(["KHR_texture_transform"]));
        assert_eq!(
            value["materials"][0]["pbrMetallicRoughness"]["baseColorTexture"]["extensions"]["KHR_texture_transform"]["offset"],
            json!([0.5, 0.5])
        );
        assert_eq!(value["materials"][1]["alphaMode"], "BLEND");
        assert_eq!(value["materials"][0]["name"], a.to_string());
        assert_eq!(value["materials"][1]["name"], b.to_string());
        assert!(
            value["materials"][1]["pbrMetallicRoughness"]["baseColorTexture"]
                .get("extensions")
                .is_none()
        );
    }

    #[test]
    fn write_gltf_refuses_a_nonfinite_parameter() {
        let material = PbrMaterial {
            roughness_factor: f32::NAN,
            ..Default::default()
        };
        assert!(
            write_gltf(
                &[MaterialEntry {
                    id: Uuid::from_u128(1),
                    material
                }],
                &HashMap::new(),
                "test"
            )
            .is_err()
        );
    }
}
