//! Construcción y edición del mundo (`JG-2`): bloque entero por defecto con alcance
//! acotado y colisión contra el jugador, más herramienta `Cincel` para piezas `1/16`.

use super::*;
use crate::inventory::{block_entry, Item, BLOCK_CATALOG};
#[cfg(test)]
use crate::player::{HALF_WIDTH, HEIGHT};
use vx_character::motion::Action;
use vx_core::boxels::{Shape, UNITS};
use winit::keyboard::KeyCode;

/// Alcance máximo de brazo en bloques para quitar, colocar y copiar bloques.
pub const REACH_BLOCKS: f64 = 7.0;

/// Estado de la herramienta fina asociada al `Cincel` (ranura 10 / tecla `0`).
pub(super) struct BuildTool {
    shape: Shape,
    preset_index: usize,
    chisel_block: vx_core::BlockId,
}

impl Default for BuildTool {
    fn default() -> Self {
        Self {
            // Constantes pares, válidas por construcción.
            shape: Shape::rectangular([4, 10, 4]).expect("pieza inicial válida"),
            preset_index: 3,
            chisel_block: vx_core::STONE,
        }
    }
}

impl BuildTool {
    /// Sincroniza el material del cincel cuando el jugador selecciona un bloque en la barra.
    pub(super) fn sync_from_hotbar(&mut self, hotbar: &inventory::Hotbar) {
        if let Some(block) = hotbar.selected_item().and_then(Item::as_block) {
            self.chisel_block = block;
        }
    }

    /// Cambia al siguiente preajuste de forma para el cincel (`G`).
    pub(super) fn cycle_chisel_preset(&mut self) {
        self.preset_index = (self.preset_index + 1) % 4;
        self.shape = match self.preset_index {
            0 => full_block_shape(),
            1 => Shape::rectangular([16, 8, 16]).expect("losa válida"),
            2 => Shape::stairs(),
            _ => Shape::rectangular([4, 10, 4]).expect("poste válido"),
        };
    }

    /// Recorre todos los materiales colocables del catálogo para el cincel (`M`).
    pub(super) fn cycle_chisel_material(&mut self) {
        let current = vx_core::material_id(self.chisel_block);
        let next = BLOCK_CATALOG
            .iter()
            .position(|entry| entry.block == current)
            .map_or(0, |idx| (idx + 1) % BLOCK_CATALOG.len());
        self.chisel_block = BLOCK_CATALOG[next].block;
    }

    fn material_name(&self) -> &'static str {
        block_entry(self.chisel_block).map_or("material", |entry| entry.display)
    }
}

/// Forma de bloque completo (`16×16×16/16`).
pub(super) fn full_block_shape() -> Shape {
    Shape::rectangular([UNITS; 3]).expect("bloque entero válido")
}

/// Forma del microcubo mínimo de cincelado (`2×2×2/16`).
pub(super) fn micro_cube_shape() -> Shape {
    Shape::rectangular([2; 3]).expect("microcubo válido")
}

/// Forma de la antorcha colocada: palo fino de `4×14×4` centrado en la celda.
pub(super) fn torch_shape() -> Shape {
    Shape::rectangular([4, 14, 4]).expect("antorcha válida")
}

/// Origen en dieciseisavos de mundo alineado a la celda entera `voxel`.
pub(super) fn full_cell_origin(voxel: [i32; 3]) -> [i64; 3] {
    voxel.map(|coord| i64::from(coord) * i64::from(UNITS))
}

/// Celda vecina adyacente a `voxel` en la normal de cara (`0=+X, 1=-X, 2=+Y, 3=-Y, 4=+Z, 5=-Z`).
pub(super) fn adjacent_voxel(voxel: [i32; 3], normal: u8) -> Option<[i32; 3]> {
    let axis = usize::from(normal / 2);
    if axis >= 3 {
        return None;
    }
    let sign = if normal.is_multiple_of(2) { 1 } else { -1 };
    let mut target = voxel;
    target[axis] = target[axis].checked_add(sign)?;
    Some(target)
}

/// Indica si colocar `shape` en `origin` (en `1/16`) solaparía con la caja del jugador.
#[cfg(test)]
fn player_overlaps_shape(feet: [f64; 3], origin: [i64; 3], shape: &Shape) -> bool {
    overlaps_body(feet, HALF_WIDTH, HEIGHT, origin, shape)
}
pub(super) fn overlaps_body(
    feet: [f64; 3],
    radius: f64,
    height: f64,
    origin: [i64; 3],
    shape: &Shape,
) -> bool {
    let p_min = [feet[0] - radius, feet[1], feet[2] - radius];
    let p_max = [feet[0] + radius, feet[1] + height, feet[2] + radius];
    let unit = f64::from(UNITS);
    shape.boxes().iter().any(|bounds| {
        let min = vx_core::boxels::Cuboid::min(*bounds);
        let max = vx_core::boxels::Cuboid::max(*bounds);
        (0..3).all(|axis| {
            let b_min = (origin[axis] + i64::from(min[axis])) as f64 / unit;
            let b_max = (origin[axis] + i64::from(max[axis])) as f64 / unit;
            b_min < p_max[axis] && p_min[axis] < b_max
        })
    })
}

/// Traduce teclas físicas numéricas (`1`–`9`, `0`) al número de ranura de la barra rápida.
pub(super) const fn hotbar_digit_key(code: KeyCode) -> Option<u8> {
    match code {
        KeyCode::Digit1 => Some(1),
        KeyCode::Digit2 => Some(2),
        KeyCode::Digit3 => Some(3),
        KeyCode::Digit4 => Some(4),
        KeyCode::Digit5 => Some(5),
        KeyCode::Digit6 => Some(6),
        KeyCode::Digit7 => Some(7),
        KeyCode::Digit8 => Some(8),
        KeyCode::Digit9 => Some(9),
        KeyCode::Digit0 => Some(0),
        _ => None,
    }
}

fn slot_key_label(index: usize) -> u8 {
    if index == 9 {
        0
    } else {
        (index + 1) as u8
    }
}

impl App {
    /// Evita aceptar ediciones cuando el guardado del terreno ya se cerró.
    pub(super) fn can_edit_terrain(&mut self) -> bool {
        if self.world_close_failed {
            self.hotbar_message("Cierre incompleto del mundo. Las ediciones están detenidas.");
            return false;
        }
        if self.player_save_pending {
            self.hotbar_message("Reintenta guardar al jugador antes de editar el terreno.");
            return false;
        }
        true
    }

    pub(super) fn building_title(&self) {
        if let (Some(window), Some(play)) = (&self.window, &self.play) {
            let slot_key = slot_key_label(self.hotbar.selected_index());
            let mode = if self.screen.is_some() {
                "menú abierto · Esc vuelve al juego"
            } else if play.captured {
                "WASD andar, X paso lento, Espacio saltar, Mayús correr, F volar, Ctrl/C bajar, Esc menú"
            } else {
                "clic para jugar"
            };
            let tool_text = match self.hotbar.selected_item() {
                Some(Item::Block(_)) => {
                    let name = self
                        .hotbar
                        .selected_item()
                        .map_or("Bloque", Item::display_name);
                    format!(
                        "[{slot_key}/10] {name} (bloque) · izq. quitar, der. colocar, 1-0/rueda barra"
                    )
                }
                Some(Item::Tool(_)) => {
                    let [x, y, z] = self.build_tool.shape.size();
                    let kind = if self.build_tool.shape.boxes().len() > 1 {
                        "escalera"
                    } else {
                        "pieza"
                    };
                    format!(
                        "[{slot_key}/10] Cincel · {} {kind} {x}×{y}×{z}/16 · izq. cincelar, der. colocar, G/X/Y/Z/R/M",
                        self.build_tool.material_name()
                    )
                }
                None => {
                    format!("[{slot_key}/10] Mano vacía · izq. quitar, 1-0/rueda barra")
                }
            };
            window.set_title(&format!(
                "Voxelcraft · {} · {mode} · {tool_text}",
                play.status()
            ));
        }
    }

    pub(super) fn select_hotbar_key(&mut self, key: u8) {
        if self.hotbar.select_number_key(key) {
            self.animate_action(Action::Use, None);
            self.build_tool.sync_from_hotbar(&self.hotbar);
            self.building_title();
        }
    }

    pub(super) fn hotbar_scroll(&mut self, delta: i32) {
        if delta != 0 {
            self.hotbar.scroll(delta);
            self.animate_action(Action::Use, None);
            self.build_tool.sync_from_hotbar(&self.hotbar);
            self.building_title();
        }
    }

    pub(super) fn building_key(&mut self, key: &str) {
        let lower = key.to_ascii_lowercase();
        if lower.len() == 1 {
            if let Ok(digit) = lower.parse::<u8>() {
                self.select_hotbar_key(digit);
                return;
            }
        }
        if self.hotbar.selected_item() != Some(Item::chisel()) {
            return;
        }
        let size = match lower.as_str() {
            "g" => {
                self.build_tool.cycle_chisel_preset();
                None
            }
            "x" | "y" | "z" => {
                let axis = match lower.as_str() {
                    "x" => 0,
                    "y" => 1,
                    _ => 2,
                };
                let mut size = self.build_tool.shape.size();
                size[axis] = if size[axis] == UNITS {
                    2
                } else {
                    size[axis] + 2
                };
                Some(size)
            }
            "r" => {
                self.build_tool.shape = self.build_tool.shape.rotated_y();
                None
            }
            "m" => {
                self.build_tool.cycle_chisel_material();
                None
            }
            _ => return,
        };
        if let Some(size) = size {
            // Procede de avanzar por el rango par 2..=16.
            match Shape::rectangular(size) {
                Ok(shape) => self.build_tool.shape = shape,
                Err(e) => {
                    eprintln!("[boxels] tamaño: {e}");
                    return;
                }
            }
        }
        self.building_title();
        println!(
            "[boxels] herramienta {:?}/16 · material {}",
            self.build_tool.shape.size(),
            self.build_tool.chisel_block
        );
    }

    /// Mensaje breve del bucle jugable: al HUD, a la consola y a la terminal.
    pub(super) fn hotbar_message(&mut self, message: impl Into<String>) {
        let message = message.into();
        println!("[juego] {message}");
        self.console.print(message.clone());
        self.hotbar_notice = Some((message, Instant::now()));
    }

    /// ¿La antorcha de mano debe estar encendida?
    ///
    /// La selección la enciende sola; `--hand-light` la fuerza para los diagnósticos.
    pub(super) fn hand_light_active(&self) -> bool {
        self.args.hand_light || self.hotbar.selected_item() == Some(Item::Block(vx_core::TORCH))
    }

    /// Secuencia de la última predicción enviada a la autoridad.
    fn pending_sequence(&self) -> Option<u64> {
        self.streamer
            .as_ref()
            .and_then(Streamer::last_pending_sequence)
    }

    /// Ata un ingreso a la predicción que acaba de crear la rotura.
    fn note_pending_grant(&mut self, before: Option<u64>, item: Item) {
        let after = self.pending_sequence();
        if after != before {
            if let Some(sequence) = after {
                self.pending_edits.reserve_grant(sequence, item);
            }
        }
    }

    /// Ata un gasto a la predicción que acaba de crear la colocación.
    fn note_pending_consume(&mut self, before: Option<u64>, slot: usize, item: Item) {
        let after = self.pending_sequence();
        if after != before {
            if let Some(sequence) = after {
                self.pending_edits.reserve_consume(sequence, slot, item);
            }
        }
    }

    /// Quita el bloque/celda entera apuntada (o cincela `2×2×2` si está activo el `Cincel`).
    pub(super) fn break_selected(&mut self, trigger: &str) {
        if !self.can_edit_terrain() {
            return;
        }
        let (eye, direction) = self.interaction_ray();
        let Some(hit) = self
            .streamer
            .as_ref()
            .and_then(|streamer| streamer.select_shape_within(eye, direction, REACH_BLOCKS))
        else {
            self.hotbar_message(format!(
                "{trigger}: sin bloque dentro de {REACH_BLOCKS} bloques"
            ));
            return;
        };
        let creative = self.args.creative;
        let chisel = self.hotbar.selected_item() == Some(Item::chisel());
        // Un cincelazo fino o una rotura creativa no entregan bloques al inventario.
        let pickup = if chisel || creative {
            None
        } else {
            Item::block(hit.block)
        };
        if let Some(item) = pickup {
            if !self.pending_edits.can_grant(&self.hotbar, item) {
                self.hotbar_message(format!(
                    "{trigger}: barra llena; no se puede recoger {} y el bloque se conserva",
                    item.display_name()
                ));
                return;
            }
        }
        let (origin, shape) = if chisel {
            (hit.micro_origin(), micro_cube_shape())
        } else {
            // Regla general: sin `Cincel`, siempre retira la celda entera sin importar el tamaño
            // ni la forma de las piezas que contenga (bloque completo, rama fina P6b, losa...).
            (full_cell_origin(hit.voxel), full_block_shape())
        };
        let before = self.pending_sequence();
        let result = match self.streamer.as_mut() {
            Some(streamer) => streamer.erase_shape(origin, &shape),
            None => return,
        };
        match result {
            Ok(()) => {
                self.animate_action(
                    if chisel {
                        Action::Chisel
                    } else {
                        Action::Break
                    },
                    Some(hit.distance),
                );
                if let Some(item) = pickup {
                    self.note_pending_grant(before, item);
                    self.hotbar_message(format!("Recogiendo {}", item.display_name()));
                } else {
                    println!(
                        "[boxels] {trigger}: {} {:?}/16 en {:?}/16",
                        if chisel { "cincel" } else { "rotura" },
                        shape.size(),
                        origin
                    );
                }
            }
            Err(e) => self.hotbar_message(format!("{trigger}: rotura rechazada: {e}")),
        }
    }

    /// Coloca un bloque entero en la celda vecina (o la forma actual si está activo el `Cincel`).
    pub(super) fn place_selected(&mut self, trigger: &str) {
        if !self.can_edit_terrain() {
            return;
        }
        let creative = self.args.creative;
        let selected = self.hotbar.selected_item();
        let chisel = selected == Some(Item::chisel());
        let block = match selected {
            Some(Item::Block(block)) => block,
            Some(Item::Tool(_)) => self.build_tool.chisel_block,
            None => {
                self.hotbar_message(format!("{trigger}: la ranura seleccionada está vacía"));
                return;
            }
        };
        let slot = self.hotbar.selected_index();
        let torch_place = !chisel && selected == Some(Item::Block(vx_core::TORCH));
        if !chisel && !creative && !self.pending_edits.can_consume(&self.hotbar, slot) {
            self.hotbar_message(format!(
                "{trigger}: no quedan unidades de {} en la ranura",
                selected.map_or("este objeto", Item::display_name)
            ));
            return;
        }
        let (eye, direction) = self.interaction_ray();
        let Some(hit) = self
            .streamer
            .as_ref()
            .and_then(|streamer| streamer.select_shape_within(eye, direction, REACH_BLOCKS))
        else {
            self.hotbar_message(format!(
                "{trigger}: sin bloque dentro de {REACH_BLOCKS} bloques"
            ));
            return;
        };
        // F9: la arcilla solo se degrada en una celda completa, aunque se coloque con el
        // Cincel en forma de bloque entero.
        let snap_clay = block == vx_core::CLAY
            && self.build_tool.shape.size() == [UNITS; 3]
            && self.build_tool.shape.boxes().len() == 1;
        let (origin, shape) = if chisel && !snap_clay {
            let Some(origin) = hit.placement_origin(&self.build_tool.shape) else {
                eprintln!("[boxels] impacto sin normal válida");
                return;
            };
            (origin, self.build_tool.shape.clone())
        } else if torch_place {
            // La antorcha se coloca como un palo fino en el centro de la celda vecina,
            // no como un cubo entero: así se reconoce en el mundo.
            let Some(target) = adjacent_voxel(hit.voxel, hit.normal) else {
                eprintln!("[boxels] impacto fuera de límites o sin normal válida");
                return;
            };
            let mut origin = full_cell_origin(target);
            origin[0] += 6;
            origin[2] += 6;
            (origin, torch_shape())
        } else {
            let Some(target) = adjacent_voxel(hit.voxel, hit.normal) else {
                eprintln!("[boxels] impacto fuera de límites o sin normal válida");
                return;
            };
            (full_cell_origin(target), full_block_shape())
        };
        if let Some(play) = &self.play {
            if overlaps_body(
                play.player.pos,
                play.player.half_width(),
                play.player.body_height(),
                origin,
                &shape,
            ) {
                self.hotbar_message(format!("{trigger}: colocación bloqueada por el jugador"));
                return;
            }
        }
        if self
            .avatar
            .as_ref()
            .is_some_and(|a| a.occupied(origin, &shape))
        {
            self.hotbar_message("Hay un personaje en ese espacio");
            return;
        }
        let before = self.pending_sequence();
        let result = match self.streamer.as_mut() {
            Some(streamer) => streamer.place_shape(origin, &shape, block),
            None => return,
        };
        match result {
            Ok(()) => {
                self.animate_action(
                    if chisel { Action::Micro } else { Action::Place },
                    Some(hit.distance),
                );
                // En clásico la unidad se gasta solo cuando la autoridad confirme la colocación.
                if !chisel && !creative {
                    if let Some(item) = selected {
                        self.note_pending_consume(before, slot, item);
                    }
                }
                println!(
                    "[boxels] {trigger}: colocación {:?}/16 en {:?}/16, material {block}",
                    shape.size(),
                    origin
                );
            }
            Err(e) => self.hotbar_message(format!("{trigger}: colocación rechazada: {e}")),
        }
    }

    /// Copia a la barra rápida el material del bloque sólido apuntado (`clic central`).
    pub(super) fn pick_selected(&mut self, trigger: &str) {
        let (eye, direction) = self.interaction_ray();
        let Some(streamer) = self.streamer.as_ref() else {
            return;
        };
        let Some(hit) = streamer.select_shape_within(eye, direction, REACH_BLOCKS) else {
            return;
        };
        let Some(item) = Item::block(hit.block) else {
            return;
        };
        if self.args.creative {
            // En creativo reutiliza y normaliza a ilimitado si ya está; si no, usa hueco
            // libre o sustituye la ranura seleccionada cuando la barra está llena.
            self.hotbar.give_unlimited(item);
        } else if !self.hotbar.select_item(item) {
            if !self.pending_edits.can_grant(&self.hotbar, item) {
                self.hotbar_message(format!(
                    "{trigger}: barra llena; no cabe {}",
                    item.display_name()
                ));
                return;
            }
            if self.hotbar.add_finite(item, 1) != 0 {
                self.hotbar_message(format!(
                    "{trigger}: barra llena; no cabe {}",
                    item.display_name()
                ));
                return;
            }
            self.hotbar.select_item(item);
        }
        self.animate_action(Action::Pickup, Some(hit.distance));
        self.build_tool.sync_from_hotbar(&self.hotbar);
        self.building_title();
        self.hotbar_message(format!(
            "{trigger}: seleccionado {} en ranura {}",
            item.display_name(),
            slot_key_label(self.hotbar.selected_index())
        ));
    }

    /// `give <material> [cantidad]`: entrega unidades finitas respetando lo reservado.
    pub(super) fn give_item(&mut self, item: Item, count: u16) {
        if self.args.creative {
            self.hotbar.give_unlimited(item);
            self.build_tool.sync_from_hotbar(&self.hotbar);
            self.hotbar_message(format!("{} ilimitado", item.display_name()));
            return;
        }
        if let Some(index) = self.hotbar.slot_index_of(item) {
            if self
                .hotbar
                .slot(index)
                .is_some_and(inventory::Slot::is_unlimited)
            {
                self.hotbar.select(index);
                self.build_tool.sync_from_hotbar(&self.hotbar);
                self.hotbar_message(format!("ya tienes {} ilimitado", item.display_name()));
                return;
            }
            if item.max_stack() == 1 {
                self.hotbar.select(index);
                self.build_tool.sync_from_hotbar(&self.hotbar);
                self.hotbar_message(format!(
                    "ya tienes {} en la ranura {}",
                    item.display_name(),
                    slot_key_label(index)
                ));
                return;
            }
        }
        let room = self
            .pending_edits
            .room_for(&self.hotbar, item)
            .min(u32::from(u16::MAX)) as u16;
        if room == 0 {
            self.hotbar_message(format!("barra llena: no cabe {}", item.display_name()));
            return;
        }
        let amount = count.min(room);
        let left = self.hotbar.add_finite(item, amount);
        debug_assert_eq!(left, 0, "la capacidad se comprobó antes de entregar");
        self.hotbar.select_item(item);
        self.build_tool.sync_from_hotbar(&self.hotbar);
        self.building_title();
        if amount < count {
            self.hotbar_message(format!(
                "se dieron {amount} de {}; la barra está llena",
                item.display_name()
            ));
        } else {
            self.hotbar_message(format!("dados {amount} × {}", item.display_name()));
        }
    }

    /// Aplica o descarta los cambios de barra cuya edición ya resolvió la autoridad.
    pub(super) fn resolve_pending_edits(&mut self, outcomes: Vec<(u64, bool)>) {
        for (sequence, accepted) in outcomes {
            self.machines.confirm(sequence, accepted);
            let outcome = self
                .pending_edits
                .resolve(&mut self.hotbar, sequence, accepted);
            match outcome {
                inventory::PendingOutcome::Granted(item) => {
                    self.hotbar_message(format!("Recogido: {}", item.display_name()));
                }
                inventory::PendingOutcome::Consumed(item) => {
                    self.hotbar_message(format!("Colocado: {}", item.display_name()));
                }
                inventory::PendingOutcome::Rejected(item) => {
                    self.hotbar_message(format!(
                        "Edición rechazada por la autoridad: {} no cambia",
                        item.display_name()
                    ));
                }
                inventory::PendingOutcome::GrantLost(item) => {
                    self.hotbar_message(format!(
                        "Aviso: no cabía {} al confirmar la rotura",
                        item.display_name()
                    ));
                }
                inventory::PendingOutcome::ConsumeLost(item) => {
                    self.hotbar_message(format!(
                        "Aviso: {} ya no estaba en la barra al confirmar",
                        item.display_name()
                    ));
                }
                inventory::PendingOutcome::None => {}
            }
            // Un solo efecto por acción aceptada: las predicciones y los rechazos no
            // llegan aquí con un resultado reproducible.
            if let Some(cue) = audio::cue_for(outcome) {
                self.audio.play(cue);
            }
            self.build_tool.sync_from_hotbar(&self.hotbar);
        }
    }

    /// Resuelve las confirmaciones disponibles de las ediciones del jugador.
    ///
    /// Lo que la autoridad aún no confirmó no se toca: ni la barra ni el terreno lo
    /// persisten, así que el cierre con una edición en vuelo queda consistente.
    pub(super) fn flush_pending_edits(&mut self) {
        let outcomes = self
            .streamer
            .as_mut()
            .map(Streamer::take_confirmed_edits)
            .unwrap_or_default();
        self.resolve_pending_edits(outcomes);
        self.machines.settle();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::first_person::FirstPerson;
    use crate::inventory::Slot;
    use vx_core::gen::WorldKind;
    use vx_core::{AIR, DIRT, STONE, WOOD};
    use vx_render::{
        BackendInfo, Camera, FrameStats, MeshVertex, RenderBackend, RenderError, SectionKey,
    };

    struct Null;
    impl RenderBackend for Null {
        fn info(&self) -> &BackendInfo {
            panic!("sin GPU en pruebas de construcción")
        }
        fn size(&self) -> (u32, u32) {
            (1, 1)
        }
        fn resize(&mut self, _: u32, _: u32) {}
        fn upload_section(
            &mut self,
            _: SectionKey,
            _: &[MeshVertex],
            _: &[u32],
        ) -> Result<(), RenderError> {
            Ok(())
        }
        fn remove_section(&mut self, _: SectionKey) {}
        fn resident_sections(&self) -> usize {
            0
        }
        fn set_camera(&mut self, _: Camera) {}
        fn render(&mut self, _: f32) -> Result<FrameStats, RenderError> {
            Ok(FrameStats::default())
        }
    }

    fn loaded_streamer() -> Streamer {
        load_streamer(Streamer::new(1, WorldKind::Plain, 42, 1))
    }

    fn load_streamer(mut streamer: Streamer) -> Streamer {
        let mut backend = Null;
        for _ in 0..400 {
            streamer.update(&mut backend, [0.5, 60.0, 0.5], 64, 64);
            if streamer.stats().columns >= 9 {
                return streamer;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        panic!("las columnas de prueba no cargaron a tiempo");
    }

    fn app_with_loaded_world(eye: [f32; 3], look: Vec3, feet: [f64; 3]) -> App {
        let mut app = App::new(parse_args_fixture());
        app.streamer = Some(loaded_streamer());
        app.last_camera.eye = eye;
        app.look = look;
        app.play = Some(FirstPerson::new(feet, 0.0, 0.0));
        app
    }

    fn set_full_cell(app: &mut App, cell: [i32; 3], block: vx_core::BlockId) {
        let streamer = app.streamer.as_mut().expect("streamer de prueba");
        let origin = full_cell_origin(cell);
        let full = full_block_shape();
        let _ = streamer.erase_shape(origin, &full);
        if block != AIR {
            streamer
                .place_shape(origin, &full, block)
                .expect("colocar bloque de prueba");
        }
    }

    fn sample_voxel(app: &App, cell: [i32; 3], micro: [u8; 3]) -> vx_core::BlockId {
        let streamer = app.streamer.as_ref().expect("streamer de prueba");
        let probe = [
            cell[0] as f32 + (f32::from(micro[0]) + 0.5) * 0.125,
            cell[1] as f32 + (f32::from(micro[1]) + 0.5) * 0.125,
            cell[2] as f32 + (f32::from(micro[2]) + 0.5) * 0.125,
        ];
        streamer
            .select_shape_within(probe, [0.0, 0.0, 1.0], 0.01)
            .map_or(AIR, |hit| hit.block)
    }

    #[test]
    fn f12_full_blocks_and_reach_for_every_height() {
        let mut app = app_with_loaded_world([99.; 3], Vec3::ZERO, [0.5, 60., 0.5]);
        app.avatar = Some(avatar::Avatar::load(&[], None, app.play.as_mut().unwrap()).unwrap());
        app.select_hotbar_key(2);
        for height in [0.25, 1., 2., 4., 7.] {
            let play = app.play.as_mut().unwrap();
            play.player.teleport([0.5, 60.5 - 0.9 * height, 0.5]);
            assert!(play
                .player
                .try_resize(height, app.streamer.as_ref().unwrap()));
            for third in [true, false] {
                let play = app.play.as_mut().unwrap();
                play.perspective.third = third;
                play.perspective.follow(
                    app.streamer.as_ref().unwrap(),
                    play.view_ray(),
                    height as f32,
                    2.,
                    0.05,
                    0.2,
                );
                set_full_cell(&mut app, [4, 60, 0], STONE);
                app.place_selected("bloque entero");
                for micro in [[0; 3], [7; 3]] {
                    assert_eq!(sample_voxel(&app, [3, 60, 0], micro), DIRT);
                }
                app.break_selected("quitar");
                assert_eq!(sample_voxel(&app, [3, 60, 0], [4; 3]), AIR);
                set_full_cell(&mut app, [4, 60, 0], AIR);
                set_full_cell(&mut app, [8, 60, 0], STONE);
                app.break_selected("fuera de alcance");
                assert_eq!(sample_voxel(&app, [8, 60, 0], [4; 3]), STONE);
                set_full_cell(&mut app, [8, 60, 0], AIR);
            }
        }
    }

    #[test]
    fn f12_wardrobe_saves_and_reloads_in_microsteps() {
        let dir = std::env::temp_dir().join(format!("vx-f12-profile-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut app = app_with_loaded_world([0.; 3], Vec3::ZERO, [0.55, 60., 0.55]);
        app.avatar =
            Some(avatar::Avatar::load(&[], Some(&dir), app.play.as_mut().unwrap()).unwrap());
        for code in [
            KeyCode::F6,
            KeyCode::ArrowRight,
            KeyCode::ArrowRight,
            KeyCode::ArrowDown,
            KeyCode::ArrowRight,
            KeyCode::ArrowDown,
            KeyCode::ArrowLeft,
            KeyCode::Escape,
        ] {
            assert!(app.wardrobe_key(code));
        }
        let play = app.play.as_mut().unwrap();
        assert_eq!(play.player.height(), 2.);
        assert!(!play.perspective.third);
        let mut loaded = FirstPerson::new([0.55, 60., 0.55], 0., 0.);
        let mut avatar = avatar::Avatar::load(&[], Some(&dir), &mut loaded).unwrap();
        avatar.simulate(&mut loaded, app.streamer.as_ref().unwrap(), 0.);
        assert_eq!(loaded.player.height(), 2.);
        assert_eq!(loaded.perspective.distance, play.perspective.distance);
        let path = dir.join("personaje.txt");
        assert!(std::fs::read_to_string(&path)
            .unwrap()
            .starts_with("v1 2 4093 "));
        std::fs::remove_file(path).unwrap();
        std::fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn f12_el_alcance_y_el_cincel_siguen_los_ojos_en_ambas_camaras() {
        let mut app = app_with_loaded_world([99.; 3], Vec3::ZERO, [0.55, 60., 0.55]);
        app.avatar = Some(avatar::Avatar::load(&[], None, app.play.as_mut().unwrap()).unwrap());
        app.select_hotbar_key(0);
        app.build_tool.shape = micro_cube_shape();
        app.build_tool.chisel_block = WOOD;
        for height in [0.25, 1., 2., 4., 7.] {
            let play = app.play.as_mut().unwrap();
            play.player.teleport([0.55, 60.55 - height * 0.9, 0.55]);
            assert!(play
                .player
                .try_resize(height, app.streamer.as_ref().unwrap()));
            let (eye, dir) = play.view_ray();
            assert!((eye[1] - 60.55).abs() < 0.001);
            let collision = play.player.half_width();
            assert!((collision - height / 6.).abs() < 1e-9);
            for third in [true, false] {
                let play = app.play.as_mut().unwrap();
                play.key(KeyCode::F5, true, false);
                play.key(KeyCode::F5, true, true);
                assert_eq!(play.perspective.third, third);
                play.perspective.follow(
                    app.streamer.as_ref().unwrap(),
                    (eye, dir),
                    height as f32,
                    2.,
                    0.05,
                    0.15,
                );
                assert_eq!(app.interaction_ray(), (eye, dir));
                set_full_cell(&mut app, [4, 60, 0], STONE);
                app.break_selected("cincel");
                assert_eq!(sample_voxel(&app, [4, 60, 0], [0, 4, 4]), AIR);
                assert_eq!(sample_voxel(&app, [4, 60, 0], [1, 4, 4]), STONE);
                app.place_selected("micropieza");
                assert_eq!(sample_voxel(&app, [4, 60, 0], [0, 4, 4]), WOOD);
            }
        }
    }

    #[test]
    fn full_cell_origin_and_adjacent_voxel_handle_negative_coordinates() {
        assert_eq!(full_cell_origin([-1, 0, -2]), [-16, 0, -32]);
        assert_eq!(adjacent_voxel([2, 10, -3], 0), Some([3, 10, -3]));
        assert_eq!(adjacent_voxel([2, 10, -3], 1), Some([1, 10, -3]));
        assert_eq!(adjacent_voxel([2, 10, -3], 2), Some([2, 11, -3]));
        assert_eq!(adjacent_voxel([2, 10, -3], 3), Some([2, 9, -3]));
        assert_eq!(adjacent_voxel([2, 10, -3], 4), Some([2, 10, -2]));
        assert_eq!(adjacent_voxel([2, 10, -3], 5), Some([2, 10, -4]));
        assert_eq!(adjacent_voxel([2, 10, -3], 6), None);
        assert_eq!(adjacent_voxel([i32::MAX, 0, 0], 0), None);
        assert_eq!(adjacent_voxel([i32::MIN, 0, 0], 1), None);
    }

    #[test]
    fn player_aabb_overlap_blocks_self_burial_and_allows_standing_or_adjacent() {
        let full = full_block_shape();
        let feet = [0.5, 1.0, 0.5];

        // Celda [0, 1, 0] ocupa y=[1, 2], solapa con el cuerpo en y=[1.0, 2.8].
        assert!(player_overlaps_shape(
            feet,
            full_cell_origin([0, 1, 0]),
            &full
        ));
        // Celda [0, 2, 0] ocupa y=[2, 3], solapa con la cabeza.
        assert!(player_overlaps_shape(
            feet,
            full_cell_origin([0, 2, 0]),
            &full
        ));
        // Celda [0, 0, 0] está justo bajo los pies (y=[0, 1]): no solapa.
        assert!(!player_overlaps_shape(
            feet,
            full_cell_origin([0, 0, 0]),
            &full
        ));
        // Celda vecina [1, 1, 0] (x=[1, 2]) frente a caja x=[0.2, 0.8]: no solapa.
        assert!(!player_overlaps_shape(
            feet,
            full_cell_origin([1, 1, 0]),
            &full
        ));

        // Pieza fina centrada [4..12] dentro de [0, 1, 0] también solapa; una lateral [0..2] no.
        let center_post = Shape::rectangular([8, 16, 8]).expect("poste");
        assert!(player_overlaps_shape(feet, [4, 16, 4], &center_post));
        let thin_edge = Shape::rectangular([2, 16, 16]).expect("borde");
        assert!(!player_overlaps_shape(
            feet,
            full_cell_origin([0, 1, 0]),
            &thin_edge
        ));
    }

    #[test]
    fn normal_mode_breaks_whole_full_block_branch_and_slab_regardless_of_size() {
        let mut app = app_with_loaded_world(
            [0.5, 60.5, 0.5],
            Vec3::new(0.5, 60.5, 4.5),
            [0.5, 59.0, 0.5],
        );

        // 1) Bloque completo colocado en la celda de aire.
        set_full_cell(&mut app, [0, 60, 3], STONE);
        app.break_selected("test-bloque");
        assert_eq!(sample_voxel(&app, [0, 60, 3], [4, 4, 4]), AIR);

        // 2) Rama fina centrada (4×4×12/16): se borra entera de un golpe aunque no mida 16³.
        let branch = Shape::rectangular([4, 4, 12]).expect("rama");
        app.streamer
            .as_mut()
            .expect("streamer")
            .place_shape([6, 60 * 16 + 6, 3 * 16 + 2], &branch, WOOD)
            .expect("colocar rama");
        app.break_selected("test-rama");
        for mz in 1..=6 {
            assert_eq!(sample_voxel(&app, [0, 60, 3], [3, 3, mz]), AIR);
        }

        // 3) Losa parcial (16×8×16/16) con el rayo mirando a su mitad inferior.
        let slab = Shape::rectangular([16, 8, 16]).expect("losa");
        app.last_camera.eye = [0.5, 60.25, 0.5];
        app.look = Vec3::new(0.5, 60.25, 4.5);
        app.streamer
            .as_mut()
            .expect("streamer")
            .place_shape(full_cell_origin([0, 60, 3]), &slab, DIRT)
            .expect("colocar losa");
        app.break_selected("test-losa");
        assert_eq!(
            sample_voxel(&app, [0, 60, 3], [0, 0, 0]),
            AIR,
            "toda la celda parcial desaparece en modo normal"
        );
        assert_eq!(sample_voxel(&app, [0, 60, 3], [7, 3, 7]), AIR);
    }

    #[test]
    fn normal_mode_places_full_block_on_grid_enforces_reach_and_blocks_player_overlap() {
        // Suelo con bloque de piedra en [0, 60, 4]; el jugador mira hacia la cara -Z (normal = 5).
        let mut app = app_with_loaded_world(
            [0.5, 60.5, 0.5],
            Vec3::new(0.5, 60.5, 4.5),
            [0.5, 59.0, 0.5],
        );
        set_full_cell(&mut app, [0, 60, 4], STONE);
        app.select_hotbar_key(2); // Tierra en ranura 2.

        // Coloca en [0, 60, 3] alineado a la rejilla de bloques enteros.
        app.place_selected("test-colocar");
        for micro in [[0, 0, 0], [7, 7, 7], [3, 5, 1]] {
            assert_eq!(sample_voxel(&app, [0, 60, 3], micro), DIRT);
        }

        // Si el jugador está justo en [0, 60, 2] donde caería el siguiente bloque, no lo coloca.
        app.play = Some(FirstPerson::new([0.5, 60.0, 2.5], 0.0, 0.0));
        app.last_camera.eye = [0.5, 61.62, 0.5];
        app.look = Vec3::new(0.5, 60.6, 3.5);
        app.place_selected("test-solape");
        assert_eq!(sample_voxel(&app, [0, 60, 2], [4, 4, 4]), AIR);

        // Si el objetivo está a > 7 bloques de distancia, el brazo no alcanza.
        set_full_cell(&mut app, [0, 60, 12], STONE);
        set_full_cell(&mut app, [0, 60, 4], AIR);
        set_full_cell(&mut app, [0, 60, 3], AIR);
        app.play = Some(FirstPerson::new([0.5, 59.0, 0.5], 0.0, 0.0));
        app.last_camera.eye = [0.5, 60.5, 0.5];
        app.look = Vec3::new(0.5, 60.5, 12.5);
        app.select_hotbar_key(1);
        app.place_selected("test-fuera-alcance");
        assert_eq!(sample_voxel(&app, [0, 60, 11], [4, 4, 4]), AIR);
    }

    #[test]
    fn chisel_tool_in_slot_ten_carves_microcubes_and_places_fine_shapes() {
        let mut app = app_with_loaded_world(
            [0.5, 60.5, 0.5],
            Vec3::new(0.5, 60.5, 4.5),
            [0.5, 59.0, 0.5],
        );
        set_full_cell(&mut app, [0, 60, 3], STONE);

        // Tecla `0` selecciona el Cincel en ranura 10.
        app.building_key("0");
        assert_eq!(app.hotbar.selected_item(), Some(Item::chisel()));

        // Clic izquierdo con Cincel solo quita un microcubo 2×2×2 dejando el resto del bloque.
        app.break_selected("test-cincel-quitar");
        assert_eq!(sample_voxel(&app, [0, 60, 3], [4, 4, 0]), AIR);
        assert_eq!(sample_voxel(&app, [0, 60, 3], [4, 4, 1]), STONE);

        // Las teclas finas siguen funcionando mientras el Cincel está activo y mantienen medidas pares.
        for key in ["g", "g", "x", "y", "z", "r", "m"] {
            app.building_key(key);
            assert!(app
                .build_tool
                .shape
                .size()
                .iter()
                .all(|s| *s >= 2 && *s <= 16 && s.is_multiple_of(2)));
        }

        // Clic derecho con Cincel coloca una pieza fina sin rellenar la celda completa.
        app.build_tool.shape = Shape::rectangular([4, 10, 4]).expect("poste");
        app.build_tool.chisel_block = WOOD;
        app.last_camera.eye = [0.5, 60.5, 0.5];
        app.look = Vec3::new(0.5, 60.5, 4.5);
        set_full_cell(&mut app, [0, 60, 4], STONE);
        set_full_cell(&mut app, [0, 60, 3], AIR);
        app.place_selected("test-cincel-colocar");
        assert_eq!(sample_voxel(&app, [0, 60, 3], [4, 4, 6]), WOOD);
        assert_eq!(sample_voxel(&app, [0, 60, 3], [0, 0, 0]), AIR);
    }

    /// Avance horizontal del jugador con las teclas mantenidas.
    fn forward(app: &App) -> f64 {
        app.play
            .as_ref()
            .expect("jugador de prueba")
            .input()
            .forward
    }

    #[test]
    fn con_el_cincel_seleccionado_x_y_r_editan_la_pieza_sin_paso_lento() {
        let mut app = app_with_loaded_world(
            [0.5, 60.5, 0.5],
            Vec3::new(0.5, 60.5, 4.5),
            [0.5, 59.0, 0.5],
        );
        app.building_key("0");
        assert_eq!(app.hotbar.selected_item(), Some(Item::chisel()));
        app.handle_game_key(KeyCode::KeyW, true, false);
        app.build_tool.shape = Shape::rectangular([4, 10, 2]).expect("pieza");

        // X solo cambia el eje X y no activa el paso lento.
        assert!(app.handle_game_key(KeyCode::KeyX, true, false));
        assert_eq!(app.build_tool.shape.size(), [6, 10, 2]);
        assert!((forward(&app) - 1.0).abs() < 1e-9);

        // R rota la pieza asimétrica y la repetición no la rota otra vez.
        assert!(app.handle_game_key(KeyCode::KeyR, true, false));
        assert_eq!(app.build_tool.shape.size(), [2, 10, 6]);
        assert!(app.handle_game_key(KeyCode::KeyR, true, true));
        assert_eq!(app.build_tool.shape.size(), [2, 10, 6]);

        // La repetición no repite el cambio de tamaño.
        assert!(app.handle_game_key(KeyCode::KeyX, true, true));
        assert_eq!(app.build_tool.shape.size(), [2, 10, 6]);

        // El mismo despacho vale con el Cincel en otra ranura.
        assert!(app
            .hotbar
            .set_slot(3, Some(Slot::unlimited(Item::chisel()))));
        assert!(app.hotbar.select(3));
        assert!(app.handle_game_key(KeyCode::KeyX, true, false));
        assert_eq!(app.build_tool.shape.size(), [4, 10, 6]);
    }

    #[test]
    fn sin_el_cincel_x_es_paso_lento_y_r_no_rota() {
        let mut app = app_with_loaded_world(
            [0.5, 60.5, 0.5],
            Vec3::new(0.5, 60.5, 4.5),
            [0.5, 59.0, 0.5],
        );
        app.hotbar.select(0);
        app.handle_game_key(KeyCode::KeyW, true, false);
        app.build_tool.shape = Shape::rectangular([4, 10, 2]).expect("pieza");

        app.hotbar_notice = None;
        assert!(app.handle_game_key(KeyCode::KeyR, true, false));
        assert_eq!(app.build_tool.shape.size(), [4, 10, 2]);
        // Sin pieza señalada, el uso de máquina deja su aviso.
        assert!(app.hotbar_notice.is_some());
        assert!(app.handle_game_key(KeyCode::KeyX, true, false));
        assert!((forward(&app) - 0.2).abs() < 1e-9);

        // Una ranura vacía se comporta igual que un bloque.
        assert!(app.handle_game_key(KeyCode::KeyX, false, false));
        let selected = app.hotbar.selected_index();
        assert!(app.hotbar.set_slot(selected, None));
        assert!(app.handle_game_key(KeyCode::KeyX, true, false));
        assert!((forward(&app) - 0.2).abs() < 1e-9);
    }

    #[test]
    fn soltar_x_limpia_el_paso_lento_aunque_se_elija_el_cincel() {
        let mut app = app_with_loaded_world(
            [0.5, 60.5, 0.5],
            Vec3::new(0.5, 60.5, 4.5),
            [0.5, 59.0, 0.5],
        );
        app.hotbar.select(0);
        app.handle_game_key(KeyCode::KeyW, true, false);
        app.handle_game_key(KeyCode::KeyX, true, false);
        assert!((forward(&app) - 0.2).abs() < 1e-9);

        app.building_key("0");
        assert_eq!(app.hotbar.selected_item(), Some(Item::chisel()));
        app.handle_game_key(KeyCode::KeyX, false, false);
        assert!((forward(&app) - 1.0).abs() < 1e-9);
    }

    #[test]
    fn una_repeticion_de_x_no_inicia_el_paso_lento_tras_cambiar_de_ranura() {
        let mut app = app_with_loaded_world(
            [0.5, 60.5, 0.5],
            Vec3::new(0.5, 60.5, 4.5),
            [0.5, 59.0, 0.5],
        );
        app.building_key("0");
        app.handle_game_key(KeyCode::KeyW, true, false);
        app.handle_game_key(KeyCode::KeyX, true, false);
        app.hotbar.select(0);

        assert!(app.handle_game_key(KeyCode::KeyX, true, true));
        assert!((forward(&app) - 1.0).abs() < 1e-9);
    }

    #[test]
    fn la_herramienta_permite_seleccionar_un_bloque_entero_de_arcilla() {
        let mut app = App::new(parse_args_fixture());
        app.select_hotbar_key(0);
        app.building_key("g");
        app.build_tool.chisel_block = vx_core::CRYSTAL;
        app.building_key("m");
        assert_eq!(app.build_tool.shape.size(), [UNITS; 3]);
        assert_eq!(app.build_tool.chisel_block, vx_core::CLAY);
    }

    #[test]
    fn el_cincel_coloca_la_arcilla_entera_alineada_para_f9() {
        let mut app = app_with_loaded_world(
            [0.5, 60.5, 0.5],
            Vec3::new(0.5, 60.5, 4.5),
            [0.5, 59.0, 0.5],
        );
        set_full_cell(&mut app, [0, 60, 4], STONE);
        app.select_hotbar_key(0);
        app.build_tool.shape = full_block_shape();
        app.build_tool.chisel_block = vx_core::CLAY;
        app.place_selected("test-arcilla-entera");
        for micro in [[0, 0, 0], [7, 7, 7], [3, 5, 1]] {
            assert_eq!(
                sample_voxel(&app, [0, 60, 3], micro),
                vx_core::CLAY,
                "la celda debe quedar completa para que F9 la degrade"
            );
        }
    }

    /// Avanza la simulación hasta que la autoridad confirme todas las ediciones pendientes.
    fn settle(app: &mut App) {
        let mut backend = Null;
        for _ in 0..800 {
            let outcomes = match app.streamer.as_mut() {
                Some(streamer) => {
                    streamer.update(&mut backend, [0.5, 60.0, 0.5], 64, 64);
                    streamer.take_confirmed_edits()
                }
                None => return,
            };
            app.resolve_pending_edits(outcomes);
            if app.pending_edits.is_empty() {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        panic!("la autoridad no confirmó las ediciones a tiempo");
    }

    #[test]
    fn el_bucle_minar_recoger_colocar_conserva_cantidades() {
        let mut app = app_with_loaded_world(
            [0.5, 60.5, 0.5],
            Vec3::new(0.5, 60.5, 4.5),
            [0.5, 59.0, 0.5],
        );
        set_full_cell(&mut app, [0, 60, 3], vx_core::CLAY);
        set_full_cell(&mut app, [0, 60, 4], STONE);
        let clay = Item::Block(vx_core::CLAY);

        // Minar: el bloque desaparece ya, pero la unidad espera la confirmación.
        app.break_selected("test-minar");
        assert_eq!(sample_voxel(&app, [0, 60, 3], [4, 4, 4]), AIR);
        assert_eq!(app.hotbar.slot_index_of(clay), None);
        assert_eq!(app.pending_edits.len(), 1);
        settle(&mut app);
        let index = app
            .hotbar
            .slot_index_of(clay)
            .expect("la arcilla debe entrar en la barra");
        assert_eq!(
            app.hotbar.slot(index).and_then(|slot| slot.count()),
            Some(1)
        );

        // Colocar: se ve el bloque al instante y la unidad se gasta al confirmar.
        app.hotbar.select(index);
        app.place_selected("test-colocar");
        assert_eq!(sample_voxel(&app, [0, 60, 3], [4, 4, 4]), vx_core::CLAY);
        assert_eq!(
            app.hotbar.slot(index).and_then(|slot| slot.count()),
            Some(1)
        );
        settle(&mut app);
        assert_eq!(app.hotbar.slot(index), None, "la única unidad se gastó");
    }

    #[test]
    fn con_la_barra_llena_no_se_rompe_el_bloque_y_se_avisa() {
        let mut app = app_with_loaded_world(
            [0.5, 60.5, 0.5],
            Vec3::new(0.5, 60.5, 4.5),
            [0.5, 59.0, 0.5],
        );
        set_full_cell(&mut app, [0, 60, 3], vx_core::CLAY);
        let mut full = crate::inventory::Hotbar::empty();
        for index in 0..crate::inventory::HOTBAR_SLOTS {
            assert!(full.set_slot(
                index,
                crate::inventory::Slot::finite(
                    Item::Block(vx_core::STONE),
                    crate::inventory::BLOCK_MAX_STACK
                )
            ));
        }
        app.hotbar = full;
        app.break_selected("test-llena");
        assert_eq!(sample_voxel(&app, [0, 60, 3], [4, 4, 4]), vx_core::CLAY);
        assert!(app.pending_edits.is_empty());
        assert!(app
            .hotbar_notice
            .as_ref()
            .is_some_and(|(message, _)| message.contains("llena")));
    }

    #[test]
    fn el_cincel_no_produce_un_bloque_entero() {
        let mut app = app_with_loaded_world(
            [0.5, 60.5, 0.5],
            Vec3::new(0.5, 60.5, 4.5),
            [0.5, 59.0, 0.5],
        );
        set_full_cell(&mut app, [0, 60, 3], STONE);
        app.select_hotbar_key(0);
        let before = app.hotbar.slot(0).and_then(|slot| slot.count());
        app.break_selected("test-cincel");
        assert_eq!(sample_voxel(&app, [0, 60, 3], [4, 4, 0]), AIR);
        assert_eq!(sample_voxel(&app, [0, 60, 3], [4, 4, 1]), STONE);
        assert!(app.pending_edits.is_empty());
        assert_eq!(app.hotbar.slot(0).and_then(|slot| slot.count()), before);
    }

    #[test]
    fn la_luz_de_mano_sigue_a_la_seleccion() {
        let mut app = App::new(parse_args_fixture());
        assert!(!app.hand_light_active());
        assert!(app.hotbar.set_slot(
            2,
            crate::inventory::Slot::finite(Item::Block(vx_core::TORCH), 1)
        ));
        app.hotbar.select(2);
        assert!(app.hand_light_active());
        app.hotbar.select(0);
        assert!(!app.hand_light_active());
        app.args.hand_light = true;
        assert!(
            app.hand_light_active(),
            "--hand-light fuerza el diagnóstico"
        );
    }

    #[test]
    fn la_antorcha_se_coloca_fina_y_se_recupera_al_romperla() {
        let mut app = app_with_loaded_world(
            [0.5, 60.5, 0.5],
            Vec3::new(0.5, 60.5, 4.5),
            [0.5, 59.0, 0.5],
        );
        set_full_cell(&mut app, [0, 60, 4], STONE);
        set_full_cell(&mut app, [0, 60, 3], AIR);
        assert!(app.hotbar.set_slot(
            2,
            crate::inventory::Slot::finite(Item::Block(vx_core::TORCH), 2)
        ));
        app.hotbar.select(2);

        app.place_selected("test-antorcha-colocar");
        let center = app
            .streamer
            .as_ref()
            .expect("streamer")
            .select_shape_within([0.5, 60.5, 3.25], [0.0, 0.0, 1.0], 2.0)
            .expect("antorcha colocada");
        assert_eq!(center.block, vx_core::TORCH);
        let corner = app
            .streamer
            .as_ref()
            .expect("streamer")
            .select_shape_within([0.1, 60.1, 3.25], [0.0, 0.0, 1.0], 2.0)
            .expect("piedra detrás");
        assert_eq!(corner.block, STONE, "la antorcha no llena la celda entera");

        app.last_camera.eye = [0.5, 60.5, 3.25];
        app.look = Vec3::new(0.5, 60.5, 5.0);
        app.break_selected("test-antorcha-romper");
        assert_eq!(
            app.streamer
                .as_ref()
                .expect("streamer")
                .select_shape_within([0.5, 60.5, 3.25], [0.0, 0.0, 1.0], 2.0)
                .expect("piedra detrás")
                .block,
            STONE
        );
        settle(&mut app);
        let index = app
            .hotbar
            .slot_index_of(Item::Block(vx_core::TORCH))
            .expect("antorcha en la barra");
        assert_eq!(
            app.hotbar.slot(index).and_then(|slot| slot.count()),
            Some(2)
        );
    }

    #[test]
    fn un_preset_sin_carpeta_de_guardado_conserva_las_ediciones_en_memoria() {
        let session = vec![String::from("--no-menu")];
        let (session_args, _) = parse_args(
            std::iter::once(String::from("vx-game"))
                .chain(session.iter().cloned())
                .collect(),
        );
        let mut app = App::new(session_args);
        app.session_argv = session.clone();
        app.streamer = Some(loaded_streamer());
        app.play = Some(FirstPerson::new([0.5, 59.0, 0.5], 0.0, 0.0));
        let world = app.streamer.as_ref().expect("streamer").world_key();
        set_full_cell(&mut app, [0, 60, 3], vx_core::TORCH);
        // La sesión en memoria lleva solo ediciones confirmadas: se drena la autoridad.
        let mut backend = Null;
        for _ in 0..400 {
            app.streamer
                .as_mut()
                .expect("streamer")
                .update(&mut backend, [0.5, 60.0, 0.5], 64, 64);
            if app.streamer.as_ref().expect("streamer").block_stats().2 == 0 {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        assert_eq!(
            app.streamer.as_ref().expect("streamer").block_stats().2,
            0,
            "la edición debe confirmarse antes de exportar la sesión"
        );

        let mut argv = session;
        argv.extend([String::from("--graphics"), String::from("alto")]);
        let prepared = app.prepare_transition(argv);

        assert_eq!(prepared.target, TransitionTarget::World);
        assert!(app.args.save_dir.is_none(), "sin partida real que tocar");
        let (bytes, carried_world) = prepared
            .carried_edits
            .expect("las ediciones viajan en memoria");
        assert_eq!(carried_world, world);
        let decoded = vx_core::save::EditLog::decode(&bytes, &world).expect("registro legible");
        assert!(decoded.columns().any(|(column, _)| *column == [0, 0]));
        let mut restored = Streamer::new(1, WorldKind::Plain, 42, 1);
        assert!(
            restored
                .import_edit_log(&bytes, &world)
                .expect("reimportar la sesión")
                >= 1,
            "la edición conservada debe volver al mundo nuevo"
        );
    }

    #[test]
    fn un_rechazo_no_duplica_ni_pierde_items() {
        use crate::inventory::PendingOutcome;

        let mut app = App::new(parse_args_fixture());
        let clay = Item::Block(vx_core::CLAY);
        let stone = Item::Block(vx_core::STONE);
        let before = app.hotbar.clone();
        app.pending_edits.reserve_grant(7, clay);
        assert_eq!(
            app.pending_edits.resolve(&mut app.hotbar, 7, false),
            PendingOutcome::Rejected(clay)
        );
        assert_eq!(
            app.hotbar, before,
            "un ingreso rechazado no cambia la barra"
        );

        let count = app.hotbar.slot(0).and_then(|slot| slot.count());
        app.pending_edits.reserve_consume(8, 0, stone);
        assert_eq!(
            app.pending_edits.resolve(&mut app.hotbar, 8, false),
            PendingOutcome::Rejected(stone)
        );
        assert_eq!(app.hotbar.slot(0).and_then(|slot| slot.count()), count);
    }

    #[test]
    fn solo_se_oye_la_accion_confirmada() {
        let mut app = App::new(parse_args_fixture());
        let clay = Item::Block(vx_core::CLAY);
        let before = app.hotbar.clone();

        app.pending_edits.reserve_grant(21, clay);
        assert_eq!(
            app.audio.take_played(),
            Vec::new(),
            "la predicción no suena"
        );
        app.resolve_pending_edits(vec![(21, false)]);
        assert_eq!(app.audio.take_played(), Vec::new());
        assert_eq!(app.hotbar, before, "un rechazo no toca la barra");

        app.pending_edits.reserve_grant(22, clay);
        app.resolve_pending_edits(vec![(22, true)]);
        assert_eq!(app.audio.take_played(), vec![audio::Cue::BlockBreak]);

        // La misma secuencia no vuelve a sonar ni a ingresar.
        app.resolve_pending_edits(vec![(22, true)]);
        assert_eq!(app.audio.take_played(), Vec::new());

        app.pending_edits
            .reserve_consume(23, 0, Item::Block(vx_core::STONE));
        app.resolve_pending_edits(vec![(23, true)]);
        assert_eq!(app.audio.take_played(), vec![audio::Cue::BlockPlace]);

        // `give` no es una acción del mundo: no suena.
        app.give_item(Item::Block(vx_core::ICE), 3);
        assert_eq!(app.audio.take_played(), Vec::new());
    }

    #[test]
    fn guardar_inmediatamente_despues_de_colocar_conserva_terreno_y_cantidad() {
        let root = std::env::temp_dir().join(format!("vx-game-cierre-jg5-{}", std::process::id()));
        std::fs::create_dir(&root).expect("carpeta propia de la prueba");
        let world = vx_core::world::WorldSpec::new(WorldKind::Plain, 42).key();
        let mut streamer = Streamer::new(1, WorldKind::Plain, 42, 1);
        streamer
            .enable_saving(&root, world)
            .expect("activar guardado");
        let mut app = App::new(parse_args_fixture());
        app.streamer = Some(load_streamer(streamer));
        app.last_camera.eye = [0.5, 60.5, 0.5];
        app.look = Vec3::new(0.5, 60.5, 4.5);
        app.play = Some(FirstPerson::new([0.5, 59.0, 0.5], 0.0, 0.0));
        set_full_cell(&mut app, [0, 60, 4], STONE);
        set_full_cell(&mut app, [0, 60, 3], AIR);
        let clay = Item::Block(vx_core::CLAY);
        assert!(app.hotbar.set_slot(0, Slot::finite(clay, 2)));
        assert!(app.hotbar.select(0));
        app.build_tool.sync_from_hotbar(&app.hotbar);
        app.place_selected("test-guardar-en-vuelo");
        assert_eq!(app.pending_edits.len(), 1);
        assert_eq!(app.hotbar.slot(0).and_then(|slot| slot.count()), Some(2));

        app.streamer
            .as_mut()
            .expect("streamer")
            .finish_saving()
            .expect("guardar terreno");
        app.flush_pending_edits();
        assert!(app.pending_edits.is_empty());
        crate::player_save::save(
            &root,
            app.play.as_ref().expect("jugador"),
            &app.hotbar,
            crate::player_save::SavedClock::from_clock(&app.clock),
        )
        .expect("guardar jugador");

        let (log, _) = vx_core::save::store::RegionStore::open(&root, world)
            .expect("reabrir partida")
            .read_region([0, 0])
            .expect("leer terreno");
        let mut edits = vx_core::boxels::BoxelEdits::default();
        log.apply_to(&mut edits).expect("recuperar ediciones");
        assert_eq!(edits.sample([0, 60, 3], [4; 3], AIR), vx_core::CLAY);
        let hotbar = crate::player_save::load(&root)
            .expect("leer jugador")
            .expect("jugador guardado")
            .hotbar
            .expect("barra guardada");
        assert_eq!(hotbar.slot(0), Slot::finite(clay, 1));
        std::fs::remove_dir_all(root).expect("retirar la partida de prueba");
    }

    #[test]
    fn give_entrega_cantidades_y_respeta_la_barra_llena() {
        let mut app = App::new(parse_args_fixture());
        let clay = Item::Block(vx_core::CLAY);
        app.give_item(clay, 5);
        let index = app.hotbar.slot_index_of(clay).expect("arcilla en la barra");
        assert_eq!(
            app.hotbar.slot(index).and_then(|slot| slot.count()),
            Some(5)
        );
        assert_eq!(app.hotbar.selected_index(), index);

        app.give_item(Item::chisel(), 1);
        assert_eq!(app.hotbar.selected_item(), Some(Item::chisel()));

        let mut full = crate::inventory::Hotbar::empty();
        for slot in 0..crate::inventory::HOTBAR_SLOTS {
            assert!(full.set_slot(
                slot,
                crate::inventory::Slot::finite(
                    Item::Block(vx_core::STONE),
                    crate::inventory::BLOCK_MAX_STACK
                )
            ));
        }
        app.hotbar = full;
        app.give_item(Item::Block(vx_core::ICE), 3);
        assert!(app
            .hotbar_notice
            .as_ref()
            .is_some_and(|(message, _)| message.contains("llena")));
        assert_eq!(app.hotbar.slot_index_of(Item::Block(vx_core::ICE)), None);

        // Creativo: si la ranura es ilimitada, `give` la selecciona sin duplicar.
        let mut creative = crate::inventory::Hotbar::empty();
        assert!(creative.set_slot(0, Some(crate::inventory::Slot::unlimited(clay))));
        app.hotbar = creative;
        app.give_item(clay, 5);
        assert_eq!(app.hotbar.selected_index(), 0);
        assert!(app.hotbar.slot(0).expect("ranura creativa").is_unlimited());
        assert_eq!(app.hotbar.slots().iter().flatten().count(), 1);
    }

    #[test]
    fn middle_click_pick_selects_or_inserts_pointed_block_and_syncs_chisel() {
        let mut app = app_with_loaded_world(
            [0.5, 60.5, 0.5],
            Vec3::new(0.5, 60.5, 4.5),
            [0.5, 59.0, 0.5],
        );
        set_full_cell(&mut app, [0, 60, 4], vx_core::CRYSTAL);

        // Cristal no está en la barra: entra como pila finita en el primer hueco libre.
        app.select_hotbar_key(1);
        app.pick_selected("test-copiar");
        assert_eq!(app.hotbar.selected_index(), 2);
        assert_eq!(
            app.hotbar.selected_item(),
            Some(Item::Block(vx_core::CRYSTAL))
        );
        assert_eq!(app.build_tool.chisel_block, vx_core::CRYSTAL);

        // Arena tampoco estaba: ocupa el siguiente hueco sin sobrescribir el cristal.
        set_full_cell(&mut app, [0, 60, 4], vx_core::SAND);
        app.pick_selected("test-copiar-existente");
        assert_eq!(app.hotbar.selected_index(), 3);
        assert_eq!(app.hotbar.selected_item(), Some(Item::Block(vx_core::SAND)));
        assert_eq!(app.build_tool.chisel_block, vx_core::SAND);
    }

    #[test]
    fn hotbar_scroll_and_digit_keys_switch_slots_and_ignore_chisel_keys_on_blocks() {
        let mut app = App::new(parse_args_fixture());
        let initial_shape = app.build_tool.shape.clone();
        let initial_material = app.build_tool.chisel_block;

        // Con un bloque seleccionado, X/Y/Z/G/R/M no alteran la herramienta de cincel.
        app.select_hotbar_key(1);
        for key in ["g", "x", "y", "z", "r", "m"] {
            app.building_key(key);
        }
        assert_eq!(app.build_tool.shape, initial_shape);
        assert_eq!(app.build_tool.chisel_block, initial_material);

        // La rueda recorre las 10 ranuras en ambos sentidos y `sync_from_hotbar` actualiza Cincel.
        app.hotbar_scroll(-1);
        assert_eq!(app.hotbar.selected_index(), 9);
        assert_eq!(app.hotbar.selected_item(), Some(Item::chisel()));
        app.hotbar_scroll(2);
        assert_eq!(app.hotbar.selected_index(), 1);
        assert_eq!(app.hotbar.selected_item(), Some(Item::Block(vx_core::DIRT)));
        assert_eq!(app.build_tool.chisel_block, vx_core::DIRT);
    }

    #[test]
    fn creative_break_ignores_full_bar_and_drops_nothing() {
        let mut app = app_with_loaded_world(
            [0.5, 60.5, 0.5],
            Vec3::new(0.5, 60.5, 4.5),
            [0.5, 59.0, 0.5],
        );
        app.args.creative = true;
        let mut full = crate::inventory::Hotbar::empty();
        for index in 0..crate::inventory::HOTBAR_SLOTS {
            assert!(full.set_slot(
                index,
                Slot::finite(
                    Item::Block(vx_core::STONE),
                    crate::inventory::BLOCK_MAX_STACK
                )
            ));
        }
        app.hotbar = full.clone();
        set_full_cell(&mut app, [0, 60, 3], vx_core::CLAY);

        // Con una reserva previa en vuelo, romper en creativo no la pisa ni exige espacio.
        app.pending_edits
            .reserve_grant(9001, Item::Block(vx_core::CLAY));
        app.break_selected("test-creativo-romper");
        assert_eq!(sample_voxel(&app, [0, 60, 3], [4, 4, 4]), AIR);
        assert_eq!(app.pending_edits.len(), 1);
        assert_eq!(app.hotbar, full);

        // Limpia la reserva sintética y comprueba que confirmar la rotura no entrega drops.
        assert_eq!(
            app.pending_edits.resolve(&mut app.hotbar, 9001, false),
            crate::inventory::PendingOutcome::Rejected(Item::Block(vx_core::CLAY))
        );
        settle(&mut app);
        assert_eq!(app.hotbar, full);
        assert_eq!(app.hotbar.slot_index_of(Item::Block(vx_core::CLAY)), None);

        // También cincelar en creativo deja intacta la barra y no reserva ingresos.
        assert!(app
            .hotbar
            .set_slot(9, Some(Slot::unlimited(Item::chisel()))));
        set_full_cell(&mut app, [0, 60, 3], STONE);
        app.select_hotbar_key(0);
        let before_chisel = app.hotbar.clone();
        app.break_selected("test-creativo-cincel");
        assert_eq!(sample_voxel(&app, [0, 60, 3], [4, 4, 0]), AIR);
        assert_eq!(sample_voxel(&app, [0, 60, 3], [4, 4, 1]), STONE);
        assert!(app.pending_edits.is_empty());
        settle(&mut app);
        assert_eq!(app.hotbar, before_chisel);
    }

    #[test]
    fn creative_place_skips_consume_and_preserves_validations() {
        let mut app = app_with_loaded_world(
            [0.5, 60.5, 0.5],
            Vec3::new(0.5, 60.5, 4.5),
            [0.5, 59.0, 0.5],
        );
        app.args.creative = true;
        set_full_cell(&mut app, [0, 60, 4], STONE);
        set_full_cell(&mut app, [0, 60, 3], AIR);

        let dirt = Item::Block(DIRT);
        let torch = Item::Block(vx_core::TORCH);
        assert!(app.hotbar.set_slot(0, Slot::finite(dirt, 1)));
        assert!(app.hotbar.set_slot(1, Slot::finite(torch, 1)));
        assert!(app.hotbar.select(0));
        app.build_tool.sync_from_hotbar(&app.hotbar);

        // Incluso con una reserva previa agotando la única unidad, creativo coloca sin reservar.
        app.pending_edits.reserve_consume(9002, 0, dirt);
        app.place_selected("test-creativo-colocar");
        assert_eq!(sample_voxel(&app, [0, 60, 3], [4, 4, 4]), DIRT);
        assert_eq!(app.pending_edits.len(), 1);
        assert_eq!(
            app.pending_edits.resolve(&mut app.hotbar, 9002, false),
            crate::inventory::PendingOutcome::Rejected(dirt)
        );
        settle(&mut app);
        assert_eq!(app.hotbar.slot(0), Slot::finite(dirt, 1));

        // Cincel y microbloques tampoco reservan ni gastan en creativo.
        set_full_cell(&mut app, [0, 60, 3], AIR);
        app.select_hotbar_key(0);
        app.build_tool.shape = Shape::rectangular([4, 10, 4]).expect("poste");
        app.build_tool.chisel_block = WOOD;
        app.place_selected("test-creativo-micro");
        assert_eq!(sample_voxel(&app, [0, 60, 3], [4, 4, 6]), WOOD);
        assert_eq!(sample_voxel(&app, [0, 60, 3], [0, 0, 0]), AIR);
        assert!(app.pending_edits.is_empty());

        // Antorcha colocada en creativo tampoco gasta ni reserva.
        set_full_cell(&mut app, [0, 60, 3], AIR);
        assert!(app.hotbar.select(1));
        app.place_selected("test-creativo-antorcha");
        let center = app
            .streamer
            .as_ref()
            .expect("streamer")
            .select_shape_within([0.5, 60.5, 3.25], [0.0, 0.0, 1.0], 2.0)
            .expect("antorcha creativa");
        assert_eq!(center.block, vx_core::TORCH);
        assert!(app.pending_edits.is_empty());
        settle(&mut app);
        assert_eq!(app.hotbar.slot(1), Slot::finite(torch, 1));

        // Validaciones de colocación siguen activas en creativo: solape con jugador y alcance.
        set_full_cell(&mut app, [0, 60, 3], STONE);
        set_full_cell(&mut app, [0, 60, 2], AIR);
        assert!(app.hotbar.select(0));
        app.play = Some(FirstPerson::new([0.5, 60.0, 2.5], 0.0, 0.0));
        app.last_camera.eye = [0.5, 61.62, 0.5];
        app.look = Vec3::new(0.5, 60.6, 3.5);
        app.place_selected("test-creativo-solape");
        assert_eq!(sample_voxel(&app, [0, 60, 2], [4, 4, 4]), AIR);

        set_full_cell(&mut app, [0, 60, 3], AIR);
        set_full_cell(&mut app, [0, 60, 4], AIR);
        set_full_cell(&mut app, [0, 60, 12], STONE);
        app.play = Some(FirstPerson::new([0.5, 59.0, 0.5], 0.0, 0.0));
        app.last_camera.eye = [0.5, 60.5, 0.5];
        app.look = Vec3::new(0.5, 60.5, 12.5);
        app.place_selected("test-creativo-alcance");
        assert_eq!(sample_voxel(&app, [0, 60, 11], [4, 4, 4]), AIR);

        // Guardado pendiente y cierre incompleto siguen bloqueando ediciones en creativo.
        set_full_cell(&mut app, [0, 60, 12], AIR);
        set_full_cell(&mut app, [0, 60, 4], STONE);
        app.look = Vec3::new(0.5, 60.5, 4.5);
        app.player_save_pending = true;
        app.place_selected("test-creativo-guardado-pendiente");
        assert_eq!(sample_voxel(&app, [0, 60, 3], [4, 4, 4]), AIR);
        app.player_save_pending = false;
        app.world_close_failed = true;
        app.place_selected("test-creativo-cierre-fallido");
        assert_eq!(sample_voxel(&app, [0, 60, 3], [4, 4, 4]), AIR);
    }

    #[test]
    fn creative_pick_selects_existing_or_copies_unlimited_even_when_full() {
        let mut app = app_with_loaded_world(
            [0.5, 60.5, 0.5],
            Vec3::new(0.5, 60.5, 4.5),
            [0.5, 59.0, 0.5],
        );
        app.args.creative = true;
        app.hotbar = crate::inventory::Hotbar::creative();
        let initial_stone = app.hotbar.slot(0);

        // Si ya está en la barra (Vidrio en ranura 7), lo selecciona sin sobrescribir la ranura 0.
        set_full_cell(&mut app, [0, 60, 4], crate::inventory::GLASS);
        app.pick_selected("test-creativo-copiar-existente");
        assert_eq!(app.hotbar.selected_index(), 7);
        assert_eq!(app.hotbar.slot(0), initial_stone);
        assert_eq!(app.build_tool.chisel_block, crate::inventory::GLASS);

        // Con la barra llena y Cristal fuera de ella, sustituye la ranura seleccionada como ilimitado.
        assert!(app.hotbar.select(0));
        set_full_cell(&mut app, [0, 60, 4], vx_core::CRYSTAL);
        app.pick_selected("test-creativo-copiar-llena");
        assert_eq!(app.hotbar.selected_index(), 0);
        assert_eq!(
            app.hotbar.slot(0),
            Some(Slot::unlimited(Item::Block(vx_core::CRYSTAL)))
        );
        assert_eq!(app.build_tool.chisel_block, vx_core::CRYSTAL);

        // Si la ranura existente era finita con un gasto pendiente, al seleccionarla pasa a ilimitada.
        let sand = Item::Block(vx_core::SAND);
        assert!(app.hotbar.set_slot(3, Slot::finite(sand, 1)));
        app.pending_edits.reserve_consume(9003, 3, sand);
        set_full_cell(&mut app, [0, 60, 4], vx_core::SAND);
        app.pick_selected("test-creativo-copiar-finita");
        assert_eq!(app.hotbar.selected_index(), 3);
        assert_eq!(app.hotbar.slot(3), Some(Slot::unlimited(sand)));
        assert_eq!(
            app.pending_edits.resolve(&mut app.hotbar, 9003, true),
            crate::inventory::PendingOutcome::Consumed(sand)
        );
        assert_eq!(app.hotbar.slot(3), Some(Slot::unlimited(sand)));

        // Con huecos libres, copia infinito en el primer hueco sin pisar la ranura activa.
        app.hotbar = crate::inventory::Hotbar::starter();
        set_full_cell(&mut app, [0, 60, 4], vx_core::CRYSTAL);
        app.pick_selected("test-creativo-copiar-hueco");
        assert_eq!(app.hotbar.selected_index(), 2);
        assert_eq!(
            app.hotbar.slot(2),
            Some(Slot::unlimited(Item::Block(vx_core::CRYSTAL)))
        );
        assert_eq!(app.hotbar.slot(0), Slot::finite(Item::Block(STONE), 16));
    }

    fn parse_args_fixture() -> Args {
        Args {
            save_dir: None,
            max_frames: None,
            max_ticks: None,
            width: 1,
            height: 1,
            radius: 1,
            view_radius: None,
            kind: WorldKind::VerticalScenic,
            vertical_window: 0,
            vertical_speed: 60.0,
            altitude: None,
            pitch: None,
            time_of_day: None,
            day_length: None,
            freeze_time: false,
            time_speed: None,
            day_night: false,
            no_day_night: false,
            seed: 20261027,
            workers: 1,
            dispatch: 1,
            results: 1,
            inflight: 1,
            stream_budget_ms: 0.0,
            skylight: false,
            blocklight: false,
            hand_light: false,
            lights: None,
            lights_per_section: 8,
            light_occlusion: false,
            atmosphere: false,
            fog_density: None,
            fog_margin: None,
            fog_start: None,
            fog_scale: None,
            fog_off: false,
            no_aerial: false,
            no_emissive: false,
            no_biome_fog: false,
            clouds: None,
            cloud_coverage: None,
            cloud_detail: true,
            cloud_volume_size: 64,
            cloud_d_max: None,
            no_view_priority: false,
            full_ao: false,
            far_no_ao_radius: None,
            lod_volumetric: false,
            graphics: None,
            graphics_preset: None,
            spawn_at: None,
            fly: false,
            fov: None,
            sensitivity: None,
            hud: None,
            lighting_preset: None,
            auto_quality: false,
            quality_target_ms: None,
            lighting_quality: None,
            lighting_quality_features: None,
            water: false,
            rivers: false,
            rivers_cache: None,
            sim_blocks: false,
            creative: false,
            textures: TextureSource::Classic,
        }
    }
}
