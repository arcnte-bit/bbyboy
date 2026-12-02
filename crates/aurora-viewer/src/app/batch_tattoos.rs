//! Inventory-only creation of tattoo wearables, one acknowledged upload at a time.

use super::App;
use crate::theme::Palette;
use crate::ui::{inventory::inventory_path, widgets};
use crate::world::inventory::{Inventory, actions, wearable};
use aurora_i18n::tr;
use aurora_net::{
    NetCommand, NetEvent,
    inventory::{InvItem, upload::Permissions},
};
use std::time::{Duration, Instant};
use uuid::Uuid;

const TATTOO: u8 = 14;

#[derive(Clone, Copy, Default, PartialEq)]
enum Placement {
    #[default]
    Head,
    Upper,
    Lower,
}

impl Placement {
    fn slot(self) -> u8 {
        match self {
            Self::Head => 26,
            Self::Upper => 27,
            Self::Lower => 28,
        }
    }
}

struct Row {
    source: Uuid,
    name: String,
    result: Option<Result<InvItem, String>>,
}

struct Run {
    owner: Uuid,
    rights: Permissions,
    next: usize,
    pending: Option<Uuid>,
}

pub(super) struct Batch {
    rows: Vec<Row>,
    placement: Placement,
    folder: Uuid,
    prefix: String,
    suffix: String,
    filter: String,
    folders: Vec<(Uuid, String)>,
    folder_generation: Option<(u64, &'static str)>,
    run: Option<Run>,
    demo_reply: Option<(Instant, NetEvent)>,
}

impl Batch {
    fn new(inv: &Inventory, ids: Vec<Uuid>) -> Self {
        let mut seen = std::collections::HashSet::new();
        let mut rows: Vec<_> = ids
            .into_iter()
            .filter(|id| seen.insert(*id))
            .filter_map(|source| {
                let item = inv.items.get(&source)?;
                Some(Row {
                    source,
                    name: item.name.clone(),
                    result: None,
                })
            })
            .collect();
        rows.sort_unstable_by(|a, b| (&a.name, a.source).cmp(&(&b.name, b.source)));
        Self {
            rows,
            placement: Placement::Head,
            folder: actions::system(inv, 5)
                .filter(|id| actions::destination(inv, *id))
                .unwrap_or(inv.root),
            prefix: String::new(),
            suffix: String::new(),
            filter: String::new(),
            folders: Vec::new(),
            folder_generation: None,
            run: None,
            demo_reply: None,
        }
    }

    fn start(&mut self, owner: Uuid, rights: Permissions) {
        if self.run.is_none() && !self.rows.is_empty() {
            self.run = Some(Run {
                owner,
                rights,
                next: 0,
                pending: None,
            });
        }
    }

    fn next(&mut self, inv: &Inventory) -> Option<NetCommand> {
        let run = self.run.as_mut()?;
        if run.pending.is_some() {
            return None;
        }
        while let Some(row) = self.rows.get_mut(run.next) {
            let prepared = (|| {
                if !actions::destination(inv, self.folder) {
                    return Err(tr!("batch-tattoo-invalid-folder").to_owned());
                }
                let asset = actions::tattoo_source(inv, row.source).ok_or_else(|| tr!("batch-tattoo-restricted").to_owned())?;
                let name = format!("{}{}{}", self.prefix, row.name, self.suffix);
                if name.trim().chars().count() > 63 {
                    return Err(tr!("batch-tattoo-name-too-long").to_owned());
                }
                let name = actions::clean_name(&name)?;
                let data = wearable::create_tattoo(&name, run.owner, run.rights, self.placement.slot(), asset)?;
                Ok((name, data))
            })();
            match prepared {
                Ok((name, data)) => {
                    let request = Uuid::new_v4();
                    run.pending = Some(request);
                    return Some(NetCommand::CreateInventoryWearable {
                        request: Some(request),
                        parent: self.folder,
                        kind: TATTOO,
                        name,
                        data,
                        permissions: Some(run.rights),
                    });
                }
                Err(reason) => {
                    row.result = Some(Err(reason));
                    run.next += 1;
                }
            }
        }
        None
    }

    fn complete(&mut self, request: Uuid, result: Result<InvItem, String>) -> bool {
        let Some(run) = self.run.as_mut().filter(|run| run.pending == Some(request)) else {
            return false;
        };
        self.rows[run.next].result = Some(result);
        run.next += 1;
        run.pending = None;
        true
    }

    fn interrupted(&mut self) {
        self.demo_reply = None;
        if let Some(run) = self.run.as_mut() {
            for row in &mut self.rows[run.next..] {
                row.result = Some(Err(tr!("batch-tattoo-interrupted").to_owned()));
            }
            run.next = self.rows.len();
            run.pending = None;
        }
    }

    fn refresh_folders(&mut self, inv: &Inventory) {
        let generation = (inv.generation, aurora_i18n::language());
        if self.folder_generation != Some(generation) {
            self.folders = inv
                .folders
                .keys()
                .copied()
                .filter(|id| actions::destination(inv, *id))
                .map(|id| (id, inventory_path(inv, id)))
                .collect();
            self.folders.sort_unstable_by(|a, b| (&a.1, a.0).cmp(&(&b.1, b.0)));
            self.folder_generation = Some(generation);
        }
    }
}

impl App {
    pub(super) fn open_batch_tattoos(&mut self, ids: Vec<Uuid>) {
        if self.batch_tattoos.is_none() {
            self.batch_tattoos = Some(Batch::new(&self.world.inventory, ids));
        }
    }

    pub(super) fn interrupt_batch_tattoos(&mut self) {
        if self.batch_tattoos.as_ref().is_some_and(|batch| batch.run.is_none()) {
            self.batch_tattoos = None;
        } else if let Some(batch) = &mut self.batch_tattoos {
            batch.interrupted();
        }
    }

    pub(super) fn batch_tattoo_completed(&mut self, request: Uuid, result: Result<InvItem, String>) {
        let Some(batch) = &mut self.batch_tattoos else { return };
        let item = result.as_ref().ok().cloned();
        if batch.complete(request, result)
            && let Some(item) = item
        {
            self.world.inventory.add_items(vec![item]);
        }
    }

    pub(super) fn show_batch_tattoos(&mut self, ctx: &egui::Context, p: &Palette) {
        if self
            .batch_tattoos
            .as_ref()
            .and_then(|batch| batch.run.as_ref())
            .is_some_and(|run| run.owner != self.world.agent_id)
        {
            self.batch_tattoos = None;
        }
        if let Some(batch) = &mut self.batch_tattoos
            && let Some((due, _)) = &batch.demo_reply
        {
            let wait = due.saturating_duration_since(Instant::now());
            if wait.is_zero() {
                if let Some((_, reply)) = batch.demo_reply.take() {
                    self.on_app_event(reply);
                }
            } else {
                ctx.request_repaint_after(wait);
            }
        }
        let inv = &self.world.inventory;
        let Some(batch) = &mut self.batch_tattoos else { return };
        let editing = batch.run.is_none();
        if editing {
            batch.refresh_folders(inv);
        }
        let done = batch.run.as_ref().map_or(0, |run| run.next);
        let finished = done == batch.rows.len();
        let mut close = false;
        widgets::Modal::new(egui::Id::unique("batch-bom-tattoo")).show(ctx, |ui| {
            ui.set_width(450.0);
            ui.heading(tr!("batch-tattoo-title"));
            if editing {
                ui.label(tr!("batch-tattoo-placement"));
                ui.horizontal(|ui| {
                    for (slot, label) in [
                        (Placement::Head, tr!("batch-tattoo-head")),
                        (Placement::Upper, tr!("batch-tattoo-upper")),
                        (Placement::Lower, tr!("batch-tattoo-lower")),
                    ] {
                        widgets::radio_value(ui, p, &mut batch.placement, slot, label);
                    }
                });
                ui.horizontal(|ui| {
                    ui.label(tr!("batch-tattoo-prefix"));
                    ui.add(egui::TextEdit::singleline(&mut batch.prefix).char_limit(63).desired_width(120.0));
                    ui.label(tr!("batch-tattoo-suffix"));
                    ui.add(egui::TextEdit::singleline(&mut batch.suffix).char_limit(63).desired_width(120.0));
                });
                ui.label(tr!("batch-tattoo-folder"));
                ui.add(egui::TextEdit::singleline(&mut batch.filter).hint_text(tr!("batch-tattoo-filter")));
                let query = batch.filter.trim().to_lowercase();
                egui::ComboBox::from_id_salt("batch-tattoo-folder")
                    .width(415.0)
                    .selected_text(inventory_path(inv, batch.folder))
                    .show_ui(ui, |ui| {
                        egui::ScrollArea::vertical().max_height(180.0).show(ui, |ui| {
                            for (id, path) in &batch.folders {
                                if path.to_lowercase().contains(&query) {
                                    ui.selectable_value(&mut batch.folder, *id, path);
                                }
                            }
                        });
                    });
            } else {
                let created = batch.rows.iter().filter(|row| matches!(&row.result, Some(Ok(_)))).count();
                let summary = tr!(
                    "batch-tattoo-progress",
                    done = done,
                    total = batch.rows.len(),
                    created = created,
                    failed = done - created
                );
                widgets::progress(
                    ui,
                    p,
                    "batch-tattoo-progress",
                    done as f32 / batch.rows.len() as f32,
                    430.0,
                    &summary,
                    None,
                );
            }
            egui::ScrollArea::vertical()
                .max_height(160.0)
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    for row in &batch.rows {
                        match &row.result {
                            Some(Ok(item)) => {
                                ui.label(tr!("batch-tattoo-created", name = item.name.clone()));
                            }
                            Some(Err(reason)) => {
                                ui.label(tr!("batch-tattoo-failed", name = row.name.clone(), reason = reason.clone()));
                            }
                            None if editing && actions::tattoo_source(inv, row.source).is_none() => {
                                ui.label(tr!(
                                    "batch-tattoo-failed",
                                    name = row.name.clone(),
                                    reason = tr!("batch-tattoo-restricted").to_owned()
                                ));
                            }
                            None => {
                                ui.label(&row.name);
                            }
                        }
                    }
                });
            ui.horizontal(|ui| {
                if editing {
                    let ready = !batch.rows.is_empty() && actions::destination(inv, batch.folder);
                    if ui
                        .add_enabled_ui(ready, |ui| {
                            widgets::primary_button_sized(ui, p, tr!("batch-tattoo-title"), egui::vec2(160.0, 28.0))
                        })
                        .inner
                        .clicked()
                    {
                        batch.start(
                            self.world.agent_id,
                            self.settings.inventory.creation_permissions.wearables.permissions(),
                        );
                    }
                }
                if editing || finished {
                    close = ui
                        .button(if editing { tr!("common-cancel") } else { tr!("common-close") })
                        .clicked();
                }
            });
        });
        if close {
            self.batch_tattoos = None;
        } else if let Some(command) = batch.next(inv) {
            self.send(command);
        }
    }

    /// Exercise the same command payload and progress reply as the live path.
    pub(super) fn demo_create_batch_tattoo(&mut self, request: Uuid, parent: Uuid, name: &str, data: &[u8], rights: Permissions) {
        let result = match aurora_assets::wearable::Wearable::parse(data) {
            Ok(layer)
                if std::env::var("AURORA_DEMO_INVENTORY").as_deref() == Ok("batch-tattoos")
                    && layer.textures.values().any(|id| *id == crate::demo::TEX_FRAMES) =>
            {
                Err(tr!("session-inventory-upload-the-server-rejected-the-new-clothing-asset").to_owned())
            }
            Ok(_) => {
                let item = InvItem {
                    id: Uuid::new_v4(),
                    asset_id: Uuid::new_v4(),
                    parent,
                    name: name.to_owned(),
                    owner: self.world.agent_id,
                    creator: self.world.agent_id,
                    asset_type: 5,
                    inv_type: 18,
                    flags: u32::from(TATTOO),
                    base_mask: 0x7fff_ffff,
                    owner_mask: 0x7fff_ffff,
                    group_mask: rights.group,
                    everyone_mask: rights.everyone,
                    next_owner_mask: rights.next_owner,
                    ..Default::default()
                };
                self.demo_documents.insert(item.id, data.to_vec());
                Ok(item)
            }
            Err(reason) => Err(reason.to_owned()),
        };
        if let Some(batch) = &mut self.batch_tattoos {
            // Leave enough time to see progress in the offline validation.
            let due = Instant::now() + Duration::from_millis(450);
            batch.demo_reply = Some((due, NetEvent::WearableCreated { request, result }));
        }
    }

    pub(super) fn seed_batch_tattoo_demo(&mut self) {
        let inv = &mut self.world.inventory;
        let original = Uuid::from_u128(8104);
        let Some(texture) = inv.items.get(&original).cloned() else { return };
        let ids = [0xbb710, 0xbb711, 0xbb712].map(Uuid::from_u128);
        inv.add_items(
            ids.into_iter()
                .zip([
                    (tr!("batch-tattoo-demo-second"), crate::demo::TEX_GRADIENT, actions::FULL),
                    (tr!("batch-tattoo-demo-rejected"), crate::demo::TEX_FRAMES, actions::FULL),
                    (tr!("batch-tattoo-demo-restricted"), crate::demo::TEX_ORM_DISC, actions::COPY),
                ])
                .map(|(id, (name, asset_id, owner_mask))| InvItem {
                    id,
                    name: name.to_owned(),
                    asset_id,
                    owner_mask,
                    ..texture.clone()
                })
                .collect(),
        );
        self.panels.inventory = true;
        self.inventory_ui.show_original(inv, original);
        self.inventory_ui.selection.extend(ids);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use aurora_assets::wearable::Wearable;

    fn fixture() -> (Inventory, Uuid, Uuid, Uuid) {
        let owner = Uuid::from_u128(1);
        let root = Uuid::from_u128(2);
        let mut inv = Inventory {
            owner,
            root,
            ..Default::default()
        };
        inv.folders.insert(
            root,
            crate::world::inventory::Folder {
                info: aurora_net::inventory::InvFolder {
                    id: root,
                    type_default: 8,
                    ..Default::default()
                },
                children: Vec::new(),
                items: Vec::new(),
                state: crate::world::inventory::FetchState::Fetched,
                library: false,
            },
        );
        crate::world::inventory::demo::seed(&mut inv, owner);
        let source = Uuid::from_u128(8104);
        let restricted = Uuid::from_u128(80);
        let mut item = inv.items[&source].clone();
        item.id = restricted;
        item.name = "Restricted".into();
        item.owner_mask &= !actions::TRANSFER;
        inv.add_items(vec![item]);
        (inv, owner, source, restricted)
    }

    #[test]
    fn batch_tattoos_set_one_slot_keep_white_tint_and_use_creation_permissions() {
        let (inv, owner, source, _) = fixture();
        let rights = Permissions {
            next_owner: actions::TRANSFER,
            group: actions::COPY,
            everyone: 0,
        };
        let folder = Uuid::from_u128(8001);
        for (placement, expected) in [(Placement::Head, 26), (Placement::Upper, 27), (Placement::Lower, 28)] {
            let mut batch = Batch::new(&inv, vec![source, source]);
            assert_eq!(batch.rows.len(), 1);
            assert_eq!(batch.placement.slot(), 26);
            batch.placement = placement;
            batch.folder = folder;
            batch.prefix = "BOM ".into();
            batch.suffix = " v2".into();
            batch.start(owner, rights);
            let Some(NetCommand::CreateInventoryWearable {
                parent,
                kind,
                name,
                data,
                permissions,
                ..
            }) = batch.next(&inv)
            else {
                panic!("expected one wearable create");
            };
            assert_eq!(parent, folder);
            assert_eq!(kind, TATTOO);
            assert_eq!(name, format!("BOM {} v2", inv.items[&source].name));
            assert_eq!(permissions, Some(rights));
            let text = std::str::from_utf8(&data).unwrap();
            assert!(text.contains(&format!("next_owner_mask {:08x}", rights.next_owner)));
            assert!(text.contains(&format!("group_mask {:08x}", rights.group)));
            let layer = Wearable::parse(&data).unwrap();
            assert_eq!(layer.kind, TATTOO);
            for slot in [26, 27, 28] {
                assert_eq!(
                    layer.textures[&slot],
                    if slot == expected {
                        inv.items[&source].asset_id
                    } else {
                        wearable::default_texture(TATTOO)
                    }
                );
            }
            assert_eq!([1071, 1072, 1073].map(|id| layer.params[&id]), [1.0; 3]);
            assert!(batch.next(&inv).is_none(), "one in-flight creation");
        }
    }

    #[test]
    fn batch_tattoos_keep_successes_and_continue_after_an_upload_error() {
        let (mut inv, owner, source, _) = fixture();
        let second = Uuid::from_u128(80_001);
        inv.items.get_mut(&source).unwrap().name = "First texture".into();
        let mut texture = inv.items[&source].clone();
        texture.id = second;
        texture.name = "Second texture".into();
        inv.add_items(vec![texture]);
        let mut batch = Batch::new(&inv, vec![source, second]);
        batch.start(owner, Permissions::default());
        let Some(NetCommand::CreateInventoryWearable {
            request: Some(first),
            name,
            ..
        }) = batch.next(&inv)
        else {
            panic!("expected the first wearable");
        };
        assert_eq!(name, inv.items[&source].name);
        assert!(batch.complete(first, Err("server rejected".into())));
        let Some(NetCommand::CreateInventoryWearable {
            request: Some(next), name, ..
        }) = batch.next(&inv)
        else {
            panic!("an upload rejection should not cancel the other items");
        };
        assert_ne!(first, next);
        let item = InvItem {
            id: Uuid::new_v4(),
            name,
            ..Default::default()
        };
        assert!(batch.complete(next, Ok(item.clone())));
        assert!(batch.next(&inv).is_none());
        assert!(!batch.complete(next, Ok(item.clone())), "duplicate reply");
        assert!(matches!(&batch.rows[1].result, Some(Ok(created)) if created.id == item.id));
    }

    #[test]
    fn batch_tattoos_match_replies_and_revalidate_sources_and_destination() {
        let (mut inv, owner, source, restricted) = fixture();
        let mut batch = Batch::new(&inv, vec![source, restricted]);
        batch.start(owner, Permissions::default());
        let Some(NetCommand::CreateInventoryWearable {
            request: Some(request), ..
        }) = batch.next(&inv)
        else {
            panic!("only the unrestricted texture can be submitted");
        };
        batch.start(owner, Permissions::default());
        assert!(batch.next(&inv).is_none());
        assert!(!batch.complete(Uuid::new_v4(), Err("unrelated".into())));
        assert!(batch.complete(request, Err("upload rejected".into())));
        assert!(!batch.complete(request, Err("duplicate acknowledgement".into())));
        assert!(batch.next(&inv).is_none());
        assert!(batch.rows.iter().all(|row| matches!(&row.result, Some(Err(_)))));

        let mut batch = Batch::new(&inv, vec![source]);
        batch.folder = Uuid::from_u128(8001);
        batch.start(owner, Permissions::default());
        inv.folders.remove(&batch.folder);
        assert!(batch.next(&inv).is_none(), "vanished destination sends nothing");

        let mut batch = Batch::new(&inv, vec![source]);
        batch.start(owner, Permissions::default());
        inv.items.get_mut(&source).unwrap().owner_mask &= !actions::COPY;
        assert!(batch.next(&inv).is_none(), "revoked texture rights send nothing");
    }
}
