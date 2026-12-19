// New code for the Aurora Viewer; no Second Life or Firestorm source is
// ported, only the conventions of the glTF 2.0 container and of the
// `LLGLTFMaterial` asset document are followed (see pbr.rs). Written at the
// human's request of 2026-12-19 (TASKS.md, task `export-pbr-materials`).

//! The object export as one .glb: the geometry of every prim as a node with
//! its transform baked into the node matrix, each face group bound to its
//! material. The model comes from the same `model::build` the Collada and
//! OBJ writers use, so the rights and the options apply as there.
//!
//! PBR materials leave with their full content from `entries`, the same
//! values `pbr::write_gltf` writes; a face without an entry leaves as a
//! plain base-colour material, so the file never needs a material asset the
//! viewer cannot fetch. Textures with pixels in `images` embed as PNG buffer
//! views; those without stay by asset UUID, as in the .gltf export.

use super::model::Model;
use super::pbr::{self, MaterialEntry};
use base64::Engine as _;
use glam::{Mat4, Vec4};
use serde_json::{Value, json};
use std::collections::HashMap;
use uuid::Uuid;

/// glTF's buffer view targets and component types.
const ARRAY_BUFFER: usize = 34962;
const ELEMENT_ARRAY_BUFFER: usize = 34963;
const F32: u32 = 5126;
const U32: u32 = 5125;
/// Primitive mode TRIANGLES.
const MODE_TRIANGLES: u8 = 4;

/// The glTF Y-up rotation, `R_x(-90°)`: maps Second Life's (x, y, z) to
/// (x, z, -y), so SL's +Z up becomes glTF's +Y and SL's +Y north becomes
/// glTF's -Z.
fn y_up() -> Mat4 {
    // R_x(-90°) written out exactly, so the baked node matrices carry no
    // float noise: (x, y, z) -> (x, z, -y).
    Mat4::from_cols(Vec4::X, Vec4::new(0.0, 0.0, -1.0, 0.0), Vec4::new(0.0, 1.0, 0.0, 0.0), Vec4::W)
}

/// A prim's node matrix: its transform with the Y-up rotation applied
/// after, baked so no viewer needs an extra rotation.
fn node_matrix(transform: &Mat4) -> Mat4 {
    y_up() * transform
}

fn f32_le(values: impl Iterator<Item = f32>) -> Vec<u8> {
    let mut out = Vec::with_capacity(values.size_hint().0 * 4);
    for v in values {
        out.extend_from_slice(&v.to_le_bytes());
    }
    out
}

fn u32_le(values: &[u32]) -> Vec<u8> {
    let mut out = Vec::with_capacity(values.len() * 4);
    for v in values {
        out.extend_from_slice(&v.to_le_bytes());
    }
    out
}

/// The binary buffer, its buffer views and its accessors, in the order the
/// document refers to them.
struct Builder {
    bin: Vec<u8>,
    buffer_views: Vec<Value>,
    accessors: Vec<Value>,
}

impl Builder {
    fn push(&mut self, bytes: &[u8], target: usize) -> usize {
        let offset = self.bin.len();
        self.bin.extend_from_slice(bytes);
        self.buffer_views
            .push(json!({"buffer": 0, "byteOffset": offset, "byteLength": bytes.len(), "target": target}));
        self.buffer_views.len() - 1
    }

    fn accessor(
        &mut self,
        buffer_view: usize,
        component_type: u32,
        count: usize,
        type_name: &str,
        min: Option<[f32; 3]>,
        max: Option<[f32; 3]>,
    ) -> usize {
        let mut acc = json!({"bufferView": buffer_view, "componentType": component_type, "count": count, "type": type_name});
        if let (Some(min), Some(max)) = (min, max) {
            acc["min"] = json!(min);
            acc["max"] = json!(max);
        }
        self.accessors.push(acc);
        self.accessors.len() - 1
    }
}

/// The GLB container: a 12-byte header, then the JSON and BIN chunks, each
/// padded to 4 bytes (JSON with spaces, BIN with nulls).
fn pack_glb(json: &str, bin: &[u8]) -> Vec<u8> {
    let json_bytes = json.as_bytes();
    let json_len = (json_bytes.len() + 3) & !3;
    let bin_len = (bin.len() + 3) & !3;
    let total = 12 + 8 + json_len + 8 + bin_len;
    let mut out = Vec::with_capacity(total);
    out.extend_from_slice(b"glTF");
    out.extend_from_slice(&2u32.to_le_bytes());
    out.extend_from_slice(&(total as u32).to_le_bytes());
    out.extend_from_slice(&(json_len as u32).to_le_bytes());
    out.extend_from_slice(b"JSON");
    out.extend_from_slice(json_bytes);
    out.resize(out.len() + (json_len - json_bytes.len()), b' ');
    out.extend_from_slice(&(bin.len() as u32).to_le_bytes());
    out.extend_from_slice(b"BIN\0");
    out.extend_from_slice(bin);
    out.resize(out.len() + (bin_len - bin.len()), 0);
    out
}

/// `write`: the .glb's bytes. One node per prim with its transform baked
/// into the node matrix; one mesh per prim, its primitives the face groups,
/// each bound to the group's material. Errors on a non-finite material
/// parameter, as `pbr::write_gltf` does. `generator` names the tool in the
/// document's `asset.generator`.
pub fn write(model: &Model, entries: &[MaterialEntry], images: &HashMap<Uuid, Vec<u8>>, generator: &str) -> Result<Vec<u8>, String> {
    let mut b = Builder {
        bin: Vec::new(),
        buffer_views: Vec::new(),
        accessors: Vec::new(),
    };
    let mut image_list: Vec<Value> = Vec::new();
    let mut by_id: HashMap<Uuid, usize> = HashMap::new();
    let mut used_transform = false;
    // the entries by id, so a material can find its content
    let pbr_index: HashMap<Uuid, usize> = entries.iter().enumerate().map(|(n, e)| (e.id, n)).collect();
    // one material per model material: its PBR content when the entry has
    // it, a plain base-colour material otherwise
    let mut materials: Vec<Value> = Vec::new();
    for m in &model.materials {
        if let Some(id) = m.pbr
            && let Some(&n) = pbr_index.get(&id)
        {
            materials.push(pbr::material_value(
                &entries[n],
                images,
                &mut image_list,
                &mut by_id,
                &mut used_transform,
            )?);
            continue;
        }
        let alpha = m.color[3].clamp(0.0, 1.0);
        materials.push(json!({
            "name": m.name,
            "pbrMetallicRoughness": {"baseColorFactor": m.color, "metallicFactor": 0.0, "roughnessFactor": 0.5},
            "alphaMode": if alpha < 1.0 { "BLEND" } else { "OPAQUE" },
            "doubleSided": true,
        }));
    }
    let mut meshes: Vec<Value> = Vec::new();
    let mut nodes: Vec<Value> = Vec::new();
    let mut scene_nodes: Vec<usize> = Vec::new();
    for prim in &model.prims {
        if prim.positions.is_empty() {
            continue;
        }
        let count = prim.positions.len();
        let mut min = [f32::INFINITY; 3];
        let mut max = [f32::NEG_INFINITY; 3];
        for p in &prim.positions {
            for c in 0..3 {
                min[c] = min[c].min(p[c]);
                max[c] = max[c].max(p[c]);
            }
        }
        let pos_view = b.push(&f32_le(prim.positions.iter().flatten().copied()), ARRAY_BUFFER);
        let pos = b.accessor(pos_view, F32, count, "VEC3", Some(min), Some(max));
        let mut attributes = json!({"POSITION": pos});
        if prim.normals.len() == count {
            let nor_view = b.push(&f32_le(prim.normals.iter().flatten().copied()), ARRAY_BUFFER);
            let nor = b.accessor(nor_view, F32, count, "VEC3", None, None);
            attributes["NORMAL"] = json!(nor);
        }
        if prim.uvs.len() == count {
            let uv_view = b.push(&f32_le(prim.uvs.iter().flatten().copied()), ARRAY_BUFFER);
            let uv = b.accessor(uv_view, F32, count, "VEC2", None, None);
            attributes["TEXCOORD_0"] = json!(uv);
        }
        let mut primitives: Vec<Value> = Vec::new();
        for group in &prim.groups {
            let idx_view = b.push(&u32_le(&group.indices), ELEMENT_ARRAY_BUFFER);
            let indices = b.accessor(idx_view, U32, group.indices.len(), "SCALAR", None, None);
            primitives
                .push(json!({"attributes": attributes.clone(), "indices": indices, "material": group.material, "mode": MODE_TRIANGLES}));
        }
        meshes.push(json!({"name": prim.name, "primitives": primitives}));
        nodes.push(json!({"name": prim.name, "mesh": meshes.len() - 1, "matrix": node_matrix(&prim.transform).to_cols_array()}));
        scene_nodes.push(nodes.len() - 1);
    }
    // one texture per image, pointing at its source, as write_gltf does
    let textures: Vec<Value> = (0..image_list.len()).map(|n| json!({"source": n})).collect();
    // embed the images whose pixels are here
    let mut images_out: Vec<Value> = Vec::new();
    for image in &image_list {
        match image["uri"].as_str().and_then(|u| u.strip_prefix("data:image/png;base64,")) {
            Some(b64) => {
                let bytes = base64::engine::general_purpose::STANDARD.decode(b64).map_err(|e| e.to_string())?;
                while !b.bin.len().is_multiple_of(4) {
                    b.bin.push(0);
                }
                let offset = b.bin.len();
                b.bin.extend_from_slice(&bytes);
                let view = b.buffer_views.len();
                b.buffer_views
                    .push(json!({"buffer": 0, "byteOffset": offset, "byteLength": bytes.len()}));
                images_out.push(json!({"mimeType": "image/png", "bufferView": view}));
            }
            // no pixels: the image stays by its asset UUID, as in the .gltf
            None => images_out.push(image.clone()),
        }
    }
    let mut doc = json!({
        "asset": {"version": "2.0", "generator": generator},
        "scene": 0,
        "scenes": [{"nodes": scene_nodes}],
        "nodes": nodes,
        "meshes": meshes,
        "materials": materials,
        "accessors": b.accessors,
        "bufferViews": b.buffer_views,
        "buffers": [{"byteLength": b.bin.len()}],
        "images": images_out,
        "textures": textures,
    });
    if used_transform {
        doc["extensionsUsed"] = json!(["KHR_texture_transform"]);
    }
    Ok(pack_glb(&doc.to_string(), &b.bin))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::build::export::model::{Group, Material, Model, Prim};
    use aurora_assets::material::PbrMaterial;
    use glam::Vec3;

    fn quad() -> Prim {
        Prim {
            name: "prim0".into(),
            transform: Mat4::from_translation(Vec3::new(2.0, 3.0, 4.0)),
            positions: vec![[-0.5, -0.5, 0.0], [0.5, -0.5, 0.0], [0.5, 0.5, 0.0], [-0.5, 0.5, 0.0]],
            normals: vec![[0.0, 0.0, 1.0]; 4],
            uvs: vec![[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]],
            groups: vec![Group {
                material: 0,
                indices: vec![0, 1, 2, 0, 2, 3],
            }],
        }
    }

    fn model() -> Model {
        Model {
            prims: vec![quad()],
            materials: vec![Material {
                name: "Material0".into(),
                texture: Uuid::from_u128(1),
                color: [1.0; 4],
                pbr: None,
            }],
        }
    }

    /// Parse a GLB: check the header and the chunk types, return the JSON.
    fn glb(bytes: &[u8]) -> Value {
        assert_eq!(&bytes[0..4], b"glTF", "magic");
        assert_eq!(u32::from_le_bytes(bytes[4..8].try_into().unwrap()), 2, "version");
        assert_eq!(
            u32::from_le_bytes(bytes[8..12].try_into().unwrap()) as usize,
            bytes.len(),
            "total length"
        );
        let json_len = u32::from_le_bytes(bytes[12..16].try_into().unwrap()) as usize;
        assert_eq!(u32::from_le_bytes(bytes[16..20].try_into().unwrap()), 0x4E4F534A, "JSON chunk");
        let json = &bytes[20..20 + json_len];
        assert_eq!(json[json_len - 1], b' ', "JSON chunk is space-padded");
        serde_json::from_slice(json).expect("valid JSON")
    }

    fn index(doc: &Value, mesh: usize, primitive: usize, key: &str) -> usize {
        let value = if key == "indices" {
            &doc["meshes"][mesh]["primitives"][primitive]["indices"]
        } else {
            &doc["meshes"][mesh]["primitives"][primitive]["attributes"][key]
        };
        let n = value.as_u64().expect("an index");
        usize::try_from(n).expect("an index fits")
    }

    #[test]
    fn the_container_is_a_valid_glb() {
        let bytes = write(&model(), &[], &HashMap::new(), "test").unwrap();
        let doc = glb(&bytes);
        assert_eq!(doc["asset"]["version"], "2.0");
        assert_eq!(doc["asset"]["generator"], "test");
        let json_len = u32::from_le_bytes(bytes[12..16].try_into().unwrap()) as usize;
        let bin = 20 + json_len;
        assert_eq!(
            u32::from_le_bytes(bytes[bin + 4..bin + 8].try_into().unwrap()),
            0x004E4942,
            "BIN chunk"
        );
        // positions, normals, uvs and the indices of the quad, 4-byte each
        assert_eq!(doc["buffers"][0]["byteLength"].as_u64().unwrap(), 4 * 12 + 4 * 12 + 4 * 8 + 6 * 4);
    }

    #[test]
    fn node_matrices_bake_the_y_up_rotation() {
        let m = node_matrix(&Mat4::from_translation(Vec3::new(2.0, 3.0, 4.0)));
        let cols = m.to_cols_array();
        assert_eq!(cols[12..16], [2.0, 4.0, -3.0, 1.0], "the translation mapped");
        assert!(
            (m.transform_point3(Vec3::Z) - Vec3::new(2.0, 5.0, -3.0)).length() < 1e-6,
            "+Z is up in glTF"
        );
    }

    #[test]
    fn every_group_binds_its_material() {
        let bytes = write(&model(), &[], &HashMap::new(), "test").unwrap();
        let doc = glb(&bytes);
        assert_eq!(doc["nodes"][0]["mesh"], 0);
        assert_eq!(doc["scenes"][0]["nodes"][0], 0);
        assert_eq!(doc["meshes"][0]["primitives"][0]["material"], 0);
        assert_eq!(doc["meshes"][0]["primitives"][0]["mode"], MODE_TRIANGLES as u64);
        assert_eq!(doc["accessors"][index(&doc, 0, 0, "indices")]["componentType"], U32 as u64);
        assert_eq!(doc["accessors"][index(&doc, 0, 0, "indices")]["count"], 6);
        let pos = index(&doc, 0, 0, "POSITION");
        assert_eq!(doc["accessors"][pos]["componentType"], F32 as u64);
        assert_eq!(doc["accessors"][pos]["min"][0], -0.5);
        assert_eq!(doc["accessors"][pos]["max"][0], 0.5);
    }

    #[test]
    fn pbr_materials_come_from_the_entries() {
        let id = Uuid::from_u128(7);
        let mut m = model();
        m.materials[0].pbr = Some(id);
        let entries = vec![MaterialEntry {
            id,
            material: PbrMaterial::default(),
        }];
        let bytes = write(&m, &entries, &HashMap::new(), "test").unwrap();
        let doc = glb(&bytes);
        let mat = &doc["materials"][0];
        assert_eq!(mat["name"], id.to_string());
        assert_eq!(mat["pbrMetallicRoughness"]["metallicFactor"], 1.0, "the asset's own values");
        assert_eq!(mat["pbrMetallicRoughness"]["roughnessFactor"], 1.0);
        assert_eq!(mat["alphaMode"], "OPAQUE");
        assert_eq!(mat["doubleSided"], false);
    }

    #[test]
    fn a_material_without_content_falls_back_to_plain_colour() {
        let mut m = model();
        m.materials[0].color = [0.25, 0.5, 0.75, 0.5];
        m.materials[0].pbr = Some(Uuid::from_u128(9)); // no entry carries it
        let bytes = write(&m, &[], &HashMap::new(), "test").unwrap();
        let doc = glb(&bytes);
        let mat = &doc["materials"][0];
        assert_eq!(mat["pbrMetallicRoughness"]["baseColorFactor"][0], 0.25);
        assert_eq!(mat["pbrMetallicRoughness"]["baseColorFactor"][1], 0.5);
        assert_eq!(mat["pbrMetallicRoughness"]["metallicFactor"], 0.0);
        assert_eq!(mat["pbrMetallicRoughness"]["roughnessFactor"], 0.5);
        assert_eq!(mat["alphaMode"], "BLEND", "the face's alpha");
        assert!(mat.get("textures").is_none());
    }

    #[test]
    fn textures_with_pixels_embed_and_others_stay_by_id() {
        let id = Uuid::from_u128(7);
        let tex = Uuid::from_u128(5);
        let normal = Uuid::from_u128(6);
        let material = PbrMaterial {
            base_color_texture: Some(tex),
            normal_texture: Some(normal),
            ..Default::default()
        };
        let mut m = model();
        m.materials[0].pbr = Some(id);
        let entries = vec![MaterialEntry { id, material }];
        let mut images: HashMap<Uuid, Vec<u8>> = HashMap::new();
        images.insert(tex, vec![1, 2, 3]);
        let bytes = write(&m, &entries, &images, "test").unwrap();
        let doc = glb(&bytes);
        assert_eq!(doc["materials"][0]["pbrMetallicRoughness"]["baseColorTexture"]["index"], 0);
        assert_eq!(doc["textures"][0]["source"], 0);
        assert_eq!(doc["images"][0]["mimeType"], "image/png");
        let view = usize::try_from(doc["images"][0]["bufferView"].as_u64().unwrap()).unwrap();
        assert_eq!(doc["bufferViews"][view]["byteLength"], 3);
        assert_eq!(doc["images"][1]["uri"], normal.to_string(), "no pixels: the asset id stays");
    }
}
