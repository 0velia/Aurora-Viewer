//! Object › Save as › Export materials: every PBR material an object's faces
//! use, written as one glTF 2.0 file (see `build/export/pbr.rs`).
//!
//! New code, no Second Life port. It deliberately checks no creator or owner
//! rights: the human asked to export the PBR materials of any object, whoever
//! made it or owns it (TASKS.md task `export-pbr-materials`, 2026-12-18).
//!
//! The export is a staged job, like `object_export.rs`, driven one frame at
//! a time: the file dialog, then the material assets resolve from the scene's
//! material store (a few per frame, never a stall), then their textures are
//! fetched and encoded to PNG on workers, then the document is written.
//! Feedback is notifications only; there is no window.

use super::App;
use crate::build::export::gather;
use crate::build::export::pbr::{self, MaterialEntry};
use crate::build::export::rights;
use crate::scene::meshes::MaterialStatus;
use crate::world::objects::LocalAppearance;
use aurora_assets::material::PbrOverride;
use crossbeam_channel::Receiver;
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::time::{Duration, Instant};
use uuid::Uuid;

/// Materials still pending by then are left out of the file.
pub(super) const MATERIALS_WAIT: Duration = Duration::from_secs(30);
/// A texture not fetched by then stays in the file by its asset id.
pub(super) const TEXTURES_WAIT: Duration = Duration::from_secs(60);
/// Textures fetched this many at a time.
pub(super) const PARALLEL: usize = 3;
/// Ask for a texture's full size, so the file carries the whole image.
pub(super) const FULL_SIZE_PX: f32 = 16384.0;

/// One material asset to export, as its first face saw it: the simulator's
/// override and the appearance edit of that face, if any. Later faces using
/// the same asset do not replace it.
pub(super) struct Wanted {
    pub(super) id: Uuid,
    pub(super) ov: Option<PbrOverride>,
    pub(super) appearance: Option<LocalAppearance>,
}

/// One texture being fetched for the file.
pub(super) struct Fetch {
    pub(super) id: Uuid,
    pub(super) since: Instant,
    pub(super) writing: Option<Receiver<Result<Vec<u8>, String>>>,
}

/// Where the staged export is.
#[derive(Default)]
enum Stage {
    #[default]
    Idle,
    /// The file dialog is open on its own thread.
    Choosing(Receiver<Option<PathBuf>>),
    /// Waiting for the material assets to resolve, a few each frame.
    Gathering {
        path: PathBuf,
        since: Instant,
        entries: Vec<MaterialEntry>,
        done: HashSet<Uuid>,
        missing: usize,
    },
    /// Fetching and encoding the textures the materials refer to.
    Texturing {
        path: PathBuf,
        entries: Vec<MaterialEntry>,
        images: HashMap<Uuid, Vec<u8>>,
        queue: VecDeque<Uuid>,
        active: Vec<Fetch>,
        missing: usize,
    },
    /// The glTF document is being written on a worker.
    Writing {
        path: PathBuf,
        reply: Receiver<Result<(usize, usize), String>>,
    },
}

#[derive(Default)]
pub(super) struct Job {
    /// The object's name, for the dialog's file name and the notices.
    name: String,
    /// One entry per distinct material asset, first face wins.
    wanted: Vec<Wanted>,
    stage: Stage,
}

impl App {
    /// Object › Save as › Export materials on the object `id`: its PBR
    /// materials, whoever created or owns it (the rights rule is skipped on
    /// purpose; see the module header).
    pub(super) fn open_material_export(&mut self, id: Uuid) {
        let Some(index) = self.world.objects.index_of_uuid(&id) else {
            return;
        };
        if !matches!(self.material_export_job.stage, Stage::Idle) {
            return;
        }
        let mut wanted: Vec<Wanted> = Vec::new();
        let mut seen: HashSet<Uuid> = HashSet::new();
        for key in gather::prims_of(&self.build, &self.world, index) {
            let Some(i) = self.world.objects.index_of(&key) else {
                continue;
            };
            let Some(o) = self.world.objects.get(i) else {
                continue;
            };
            for face in 0..7 {
                let Some(mid) = o.visual_material(face) else {
                    continue;
                };
                // first face wins: a material exported once is enough, and
                // its first face is the one the user sees on the object.
                if !seen.insert(mid) {
                    continue;
                }
                let ov = self
                    .world
                    .gltf_overrides
                    .get(&key)
                    .and_then(|s| s.iter().rev().find(|(f, _)| *f as usize == face))
                    .map(|(_, ov)| ov.clone())
                    .filter(|_| o.takes_simulator_override(face));
                wanted.push(Wanted {
                    id: mid,
                    ov,
                    appearance: o.local_appearance(face),
                });
            }
        }
        let name = self
            .build
            .props
            .get(&id)
            .filter(|p| p.full)
            .or_else(|| self.interactions.props.get(&id).filter(|p| p.full))
            .cloned()
            .map(|p| p.name)
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| id.to_string());
        if wanted.is_empty() {
            let body = aurora_i18n::tr!("material-export-none", object = name.as_str());
            self.world.notifications.push(
                crate::world::notifications::Kind::Info,
                aurora_i18n::tr!("material-export-title").to_owned(),
                body,
                crate::world::notifications::Data::None,
            );
            return;
        }
        self.material_export_job.name = name;
        self.material_export_job.wanted = wanted;
        self.material_export_choose_file();
    }

    /// The file dialog, on its own thread, like the object export's.
    fn material_export_choose_file(&mut self) {
        let name = format!("{}.gltf", rights::file_stem(&self.material_export_job.name));
        let title = aurora_i18n::tr!("material-export-gltf").to_owned();
        let filter = aurora_i18n::tr!("material-export-gltf-files").to_owned();
        let (tx, rx) = crossbeam_channel::bounded(1);
        let wake = self.egui_ctx.clone();
        let spawned = std::thread::Builder::new().name("material-export-dialog".into()).spawn(move || {
            let path = rfd::FileDialog::new()
                .set_title(title)
                .add_filter(filter, &["gltf"])
                .set_file_name(name)
                .save_file();
            let _ = tx.send(path);
            wake.request_repaint();
        });
        if let Err(e) = spawned {
            log::warn!("material export: no file dialog: {e}");
            return;
        }
        self.material_export_job.stage = Stage::Choosing(rx);
    }

    /// One frame of the staged export: the dialog's answer, the materials
    /// resolved, the textures fetched, the file written, and the notice
    /// after.
    pub(super) fn material_export_step(&mut self, ctx: &egui::Context) {
        let now = Instant::now();
        let stage = std::mem::take(&mut self.material_export_job.stage);
        self.material_export_job.stage = match stage {
            Stage::Idle => Stage::Idle,
            Stage::Choosing(rx) => match rx.try_recv() {
                Ok(Some(path)) => Stage::Gathering {
                    path,
                    since: now,
                    entries: Vec::new(),
                    done: HashSet::new(),
                    missing: 0,
                },
                Ok(None) | Err(crossbeam_channel::TryRecvError::Disconnected) => Stage::Idle,
                Err(crossbeam_channel::TryRecvError::Empty) => Stage::Choosing(rx),
            },
            Stage::Gathering {
                path,
                since,
                mut entries,
                mut done,
                mut missing,
            } => {
                for slot in self.material_export_job.wanted.iter_mut() {
                    if done.contains(&slot.id) {
                        continue;
                    }
                    match self.scene.materials.resolve(&slot.id) {
                        MaterialStatus::Loaded(base) => {
                            let mut material = (*base).clone();
                            if let Some(ov) = slot.ov.as_ref() {
                                material.apply_override(ov);
                            }
                            if let Some(appearance) = slot.appearance.take() {
                                appearance.apply_pbr(&mut material);
                            }
                            entries.push(MaterialEntry { id: slot.id, material });
                            done.insert(slot.id);
                        }
                        MaterialStatus::Missing => {
                            log::warn!("material export: {} is not in the material store", slot.id);
                            missing += 1;
                            done.insert(slot.id);
                        }
                        MaterialStatus::Pending => {}
                    }
                }
                let complete = done.len() == self.material_export_job.wanted.len();
                if complete || now.duration_since(since) > MATERIALS_WAIT {
                    if !complete {
                        let left = self.material_export_job.wanted.len() - done.len();
                        log::warn!("material export: {left} materials never loaded, left out");
                    }
                    if entries.is_empty() {
                        self.material_export_done(&path, Err("no materials resolved".into()));
                        Stage::Idle
                    } else {
                        self.material_export_texture(path, entries, missing)
                    }
                } else {
                    Stage::Gathering {
                        path,
                        since,
                        entries,
                        done,
                        missing,
                    }
                }
            }
            Stage::Texturing {
                path,
                entries,
                mut images,
                mut queue,
                mut active,
                missing,
            } => {
                while active.len() < PARALLEL
                    && let Some(id) = queue.pop_front()
                {
                    active.push(Fetch {
                        id,
                        since: now,
                        writing: None,
                    });
                }
                let mut finished = Vec::new();
                for (n, fetch) in active.iter_mut().enumerate() {
                    if let Some(rx) = &fetch.writing {
                        match rx.try_recv() {
                            Ok(result) => finished.push((n, result)),
                            Err(crossbeam_channel::TryRecvError::Disconnected) => {
                                finished.push((n, Err("stopped".into())));
                            }
                            Err(crossbeam_channel::TryRecvError::Empty) => {}
                        }
                        continue;
                    }
                    if now.duration_since(fetch.since) > TEXTURES_WAIT {
                        log::warn!("material export: texture timed out");
                        finished.push((n, Err("timed out".into())));
                        continue;
                    }
                    self.scene.textures.note_usage_fixed(&fetch.id, FULL_SIZE_PX);
                    let source = self.scene.textures.preview_source(&fetch.id);
                    // the original's pixels (discard 0), never a smaller level
                    let complete = source.local.is_some() || source.procedural || source.decoded == Some(0);
                    if !complete {
                        continue;
                    }
                    let (tx, rx) = crossbeam_channel::bounded(1);
                    fetch.writing = Some(rx);
                    let (id, wake) = (fetch.id, ctx.clone());
                    self.scene.jobs.execute(move || {
                        let result = source
                            .inspector_image(id)
                            .ok_or_else(|| "not decoded".to_string())
                            .and_then(|image| {
                                let mut out = std::io::Cursor::new(Vec::new());
                                image::write_buffer_with_format(
                                    &mut out,
                                    &image.rgba,
                                    image.size[0],
                                    image.size[1],
                                    image::ColorType::Rgba8,
                                    image::ImageFormat::Png,
                                )
                                .map_err(|e| e.to_string())?;
                                Ok(out.into_inner())
                            });
                        let _ = tx.send(result);
                        wake.request_repaint();
                    });
                }
                for (n, result) in finished.into_iter().rev() {
                    let fetch = active.swap_remove(n);
                    match result {
                        Ok(bytes) => {
                            images.insert(fetch.id, bytes);
                        }
                        Err(reason) => log::warn!("material export: texture {} stays by its asset id: {reason}", fetch.id),
                    }
                }
                if active.is_empty() && queue.is_empty() {
                    self.material_export_write(ctx, path, entries, images, missing)
                } else {
                    Stage::Texturing {
                        path,
                        entries,
                        images,
                        queue,
                        active,
                        missing,
                    }
                }
            }
            Stage::Writing { path, reply } => match reply.try_recv() {
                Ok(result) => {
                    self.material_export_done(&path, result);
                    Stage::Idle
                }
                Err(crossbeam_channel::TryRecvError::Disconnected) => {
                    self.material_export_done(&path, Err("stopped".into()));
                    Stage::Idle
                }
                Err(crossbeam_channel::TryRecvError::Empty) => Stage::Writing { path, reply },
            },
        };
    }

    /// The texture demand, after the materials resolved: every texture the
    /// materials refer to, once each.
    fn material_export_texture(&mut self, path: PathBuf, entries: Vec<MaterialEntry>, missing: usize) -> Stage {
        let mut queue: VecDeque<Uuid> = VecDeque::new();
        let mut seen: HashSet<Uuid> = HashSet::new();
        for entry in &entries {
            for slot in [
                entry.material.base_color_texture,
                entry.material.normal_texture,
                entry.material.metallic_roughness_texture,
                entry.material.emissive_texture,
            ] {
                if let Some(id) = slot
                    && seen.insert(id)
                {
                    queue.push_back(id);
                }
            }
        }
        Stage::Texturing {
            path,
            entries,
            images: HashMap::new(),
            queue,
            active: Vec::new(),
            missing,
        }
    }

    /// pbr::write_gltf and the file, on a worker, like the object export's.
    fn material_export_write(
        &mut self,
        ctx: &egui::Context,
        path: PathBuf,
        entries: Vec<MaterialEntry>,
        images: HashMap<Uuid, Vec<u8>>,
        missing: usize,
    ) -> Stage {
        let tool = format!("Aurora Viewer {}", aurora_version::version());
        let (tx, rx) = crossbeam_channel::bounded(1);
        let wake = ctx.clone();
        let target = path.clone();
        let spawned = std::thread::Builder::new().name("material-export".into()).spawn(move || {
            let result = pbr::write_gltf(&entries, &images, &tool)
                .and_then(|text| crate::atomic_file::write(&target, text.as_bytes()).map_err(|e| e.to_string()));
            let _ = tx.send(result.map(|()| (entries.len(), missing)));
            wake.request_repaint();
        });
        if let Err(e) = spawned {
            log::warn!("material export: no worker thread: {e}");
            self.material_export_done(&path, Err(e.to_string()));
            return Stage::Idle;
        }
        Stage::Writing { path, reply: rx }
    }

    /// The notice after the export, like the object export's: a notification
    /// only, no window to close.
    fn material_export_done(&mut self, path: &std::path::Path, result: Result<(usize, usize), String>) {
        use crate::world::notifications::{Data, Kind};
        let object = self.material_export_job.name.clone();
        let file = path.display().to_string();
        match result {
            Ok((written, missing)) => {
                log::info!("material export: saved");
                let mut body = aurora_i18n::tr!("material-export-success", count = written, file = file.as_str());
                if missing > 0 {
                    body.push(' ');
                    body.push_str(&aurora_i18n::tr!("material-export-textures-missing", count = missing));
                }
                self.world
                    .notifications
                    .push(Kind::Info, aurora_i18n::tr!("material-export-title").to_owned(), body, Data::None);
            }
            Err(reason) => {
                log::warn!("material export failed: {reason}");
                let body = aurora_i18n::tr!("material-export-failure", object = object.as_str(), file = file.as_str());
                self.world
                    .notifications
                    .push(Kind::Alert, aurora_i18n::tr!("material-export-title").to_owned(), body, Data::None);
            }
        }
    }

    /// AURORA_DEMO_MATERIAL_EXPORT: the painted cube before us, then the
    /// file dialog on it; with AURORA_DEMO_MATERIAL_EXPORT_FILE, Export
    /// materials to that file without the dialog.
    pub(super) fn material_export_demo_steps(&mut self) {
        use crate::demo::material_export as fixture;
        if fixture::mode().filter(|_| self.demo).is_none() {
            return;
        }
        let root = fixture::id(fixture::ROOT);
        match self.frame_count {
            // saved panels must not cover the cube
            580 => {
                self.panels.chat = false;
                self.panels.people = false;
                self.panels.inventory = false;
                self.panels.minimap = false;
                self.panels.settings = false;
            }
            600 => {
                let forward = self.camera.forward().with_z(0.0).normalize_or(glam::Vec3::X);
                let side = glam::Vec3::new(forward.y, -forward.x, 0.0);
                let at = self.world.agent.position + forward * 3.5 + side * 1.4;
                let at = glam::Vec3::new(at.x, at.y, at.z - 0.6);
                for ev in fixture::events(at) {
                    self.world.apply(ev);
                }
                let parent = self.world.inventory.root;
                self.world.inventory.add_items(fixture::inventory_items(parent));
                log::info!("demo material export: cube at {at:?}");
            }
            700 => self.open_material_export(root),
            900 => {
                if let Some(path) = fixture::file()
                    && matches!(self.material_export_job.stage, Stage::Choosing(_))
                {
                    log::info!("demo material export: saving to {}", path.display());
                    self.material_export_job.stage = Stage::Gathering {
                        path,
                        since: Instant::now(),
                        entries: Vec::new(),
                        done: HashSet::new(),
                        missing: 0,
                    };
                }
            }
            _ => {}
        }
    }
}
