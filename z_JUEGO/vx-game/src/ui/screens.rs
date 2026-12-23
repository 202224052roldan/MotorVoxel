//! Pantallas modales, navegación y acciones de los menús del juego.

use winit::event::KeyEvent;
use winit::keyboard::{Key, ModifiersState, NamedKey};

use crate::{
    console, first_person, graphics, settings, ui, world_display_name, worlds, App, Relaunch,
    FOG_STEPS, TITLE,
};

/// Traduce una tecla de winit a la navegación del menú; la base de interfaz no conoce winit.
fn nav_key(event: &KeyEvent, modifiers: ModifiersState) -> Option<ui::NavKey> {
    match event.logical_key {
        Key::Named(NamedKey::ArrowUp) => Some(ui::NavKey::Up),
        Key::Named(NamedKey::ArrowDown) => Some(ui::NavKey::Down),
        Key::Named(NamedKey::ArrowLeft) => Some(ui::NavKey::Left),
        Key::Named(NamedKey::ArrowRight) => Some(ui::NavKey::Right),
        Key::Named(NamedKey::Tab) if modifiers.shift_key() => Some(ui::NavKey::Prev),
        Key::Named(NamedKey::Tab) => Some(ui::NavKey::Next),
        Key::Named(NamedKey::Enter) | Key::Named(NamedKey::Space) => Some(ui::NavKey::Accept),
        Key::Named(NamedKey::Escape) => Some(ui::NavKey::Back),
        _ => None,
    }
}

/// Siguiente preset del selector cíclico de calidad. Sin preset fijado, el primer paso elige
/// bajo y el anterior, ultra: el reinicio necesita un preset concreto.
pub(crate) fn next_preset(
    current: Option<graphics::GraphicsPreset>,
    delta: i32,
) -> graphics::GraphicsPreset {
    use graphics::GraphicsPreset;
    const ALL: [GraphicsPreset; 4] = [
        GraphicsPreset::Low,
        GraphicsPreset::Medium,
        GraphicsPreset::High,
        GraphicsPreset::Ultra,
    ];
    match current.and_then(|preset| ALL.iter().position(|&other| other == preset)) {
        Some(index) => {
            let next = (index as i32 + delta).rem_euclid(ALL.len() as i32);
            ALL[next as usize]
        }
        None if delta < 0 => GraphicsPreset::Ultra,
        None => GraphicsPreset::Low,
    }
}

/// Modos de nubes del selector, en su orden cíclico.
const CLOUD_MODES: [vx_render::clouds::CloudMode; 3] = [
    vx_render::clouds::CloudMode::Off,
    vx_render::clouds::CloudMode::Layer,
    vx_render::clouds::CloudMode::Volumetric,
];

/// Siguiente modo de nubes del selector cíclico.
pub(crate) fn next_cloud(
    current: vx_render::clouds::CloudMode,
    delta: i32,
) -> vx_render::clouds::CloudMode {
    let index = CLOUD_MODES
        .iter()
        .position(|&mode| mode == current)
        .unwrap_or(0);
    let len = CLOUD_MODES.len() as i32;
    CLOUD_MODES[(index as i32 + delta).rem_euclid(len) as usize]
}

/// Nombre del modo de nubes en la pantalla de ajustes.
fn cloud_label(mode: vx_render::clouds::CloudMode) -> &'static str {
    match mode {
        vx_render::clouds::CloudMode::Off => "apagadas",
        vx_render::clouds::CloudMode::Layer => "2D",
        vx_render::clouds::CloudMode::Volumetric => "volumétricas",
    }
}

/// Recorta el valor de un campo de texto para que quepa a la derecha del panel: si es
/// largo se enseña el final (donde está el cursor) precedido de `..`.
pub(crate) fn fit_field_value(value: &str) -> String {
    /// Columnas que puede ocupar el valor de un campo.
    const COLUMNS: usize = 22;
    let count = value.chars().count();
    if count <= COLUMNS {
        return value.to_owned();
    }
    let tail: String = value.chars().skip(count - (COLUMNS - 2)).collect();
    format!("..{tail}")
}

/// Posición de `value` dentro de `range`, en `0.0..=1.0` (perilla del deslizador).
pub(crate) fn fraction_of(value: f32, range: (f32, f32)) -> f32 {
    let (lo, hi) = range;
    if hi <= lo {
        return 0.0;
    }
    ((value - lo) / (hi - lo)).clamp(0.0, 1.0)
}

/// Pantalla modal del juego.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Screen {
    /// Pantalla de inicio (solo cuando la sesión arranca sin mundo): «Jugar», «Crear mundo»,
    /// «Ajustes» y «Salir».
    Home,
    /// Lista de los mundos de `mundos/`.
    Worlds,
    /// Acciones del mundo elegido: «Entrar», «Borrar» y «Volver».
    WorldActions,
    /// Formulario de «Crear mundo».
    CreateWorld,
    /// Confirmación de borrado, con el nombre del mundo que se va a borrar.
    DeleteWorld,
    /// Pausa: «Volver al juego», «Ajustes» y «Guardar y salir» (o «Guardar y volver al
    /// inicio» si el mundo se abrió desde el menú).
    Pause,
    /// Catálogo de materiales y barra rápida de un mundo creativo.
    Creative,
    /// Ajustes: calidad, distancia, campo de visión, sensibilidad, nubes, niebla y HUD.
    Settings,
    /// Pantalla de progreso mientras se hornea o carga la red de ríos en segundo plano (RD-3).
    LoadingRivers,
}

/// Volver puede cambiar de pantalla, devolver el control al jugador o cancelar la carga.
enum BackAction {
    Stay,
    Open(Screen),
    Resume,
    CancelRiverBake,
}

impl Screen {
    fn back_action(self, menu_session: bool) -> BackAction {
        match self {
            Self::Home => BackAction::Stay,
            Self::Worlds | Self::CreateWorld => BackAction::Open(Self::Home),
            Self::WorldActions => BackAction::Open(Self::Worlds),
            Self::DeleteWorld => BackAction::Open(Self::WorldActions),
            Self::Settings if menu_session => BackAction::Open(Self::Home),
            Self::Settings => BackAction::Open(Self::Pause),
            Self::Pause | Self::Creative => BackAction::Resume,
            Self::LoadingRivers => BackAction::CancelRiverBake,
        }
    }
}

/// Campos de texto de «Crear mundo».
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Field {
    /// Nombre visible del mundo.
    Name,
    /// Semilla en texto: vacía = al azar; si no es un número, se deriva del texto.
    Seed,
}

/// Lo que se está escribiendo en «Crear mundo».
///
/// El nombre se guarda tal cual hasta el momento de crear (así se puede escribir cualquier
/// letra); la carpeta sale de su versión saneada. La semilla vacía significa «al azar».
#[derive(Clone, Debug)]
pub(crate) struct Draft {
    pub(crate) name: String,
    pub(crate) seed: String,
    pub(crate) kind: worlds::WorldType,
    pub(crate) mode: worlds::WorldMode,
    pub(crate) rivers: bool,
}

impl Default for Draft {
    fn default() -> Self {
        Self {
            name: String::from("Mundo nuevo"),
            seed: String::new(),
            kind: worlds::WorldType::Classic,
            mode: worlds::WorldMode::Classic,
            rivers: true,
        }
    }
}

impl App {
    /// Abre el menú de pausa: suelta el ratón (el jugador deja de andar) y oscurece la
    /// pantalla con el velo del menú.
    pub(crate) fn open_pause(&mut self) {
        // La pantalla se fija antes de soltar el ratón para que el título diga «menú».
        self.screen = Some(Screen::Pause);
        self.rebuild_menu();
        self.set_capture(false);
        println!("[menu] pausa: Esc vuelve al juego");
    }

    /// Cierra la pausa y devuelve el ratón al jugador.
    fn close_pause(&mut self) {
        self.screen = None;
        self.rebuild_menu();
        self.set_capture(true);
    }

    /// Abre la pantalla de ajustes desde la pausa.
    pub(crate) fn open_settings(&mut self) {
        self.screen = Some(Screen::Settings);
        self.rebuild_menu();
    }

    /// Vuelve de los ajustes a la pausa.
    fn back_to_pause(&mut self) {
        self.screen = Some(Screen::Pause);
        self.rebuild_menu();
    }

    /// Rehace las filas de la pantalla abierta. El menú conserva el foco por identificador,
    /// así que ajustar un deslizador no lo mueve de sitio, y la lista de mundos conserva el
    /// desplazamiento.
    pub(crate) fn rebuild_menu(&mut self) {
        let rows = match self.screen {
            Some(Screen::Home) => self.home_rows(),
            Some(Screen::Worlds) => self.worlds_rows(),
            Some(Screen::WorldActions) => self.world_actions_rows(),
            Some(Screen::CreateWorld) => self.create_rows(),
            Some(Screen::DeleteWorld) => self.delete_rows(),
            Some(Screen::Pause) => self.pause_rows(),
            Some(Screen::Settings) => self.settings_rows(),
            Some(Screen::LoadingRivers) => self.loading_rivers_rows(),
            Some(Screen::Creative) | None => Vec::new(),
        };
        // Solo la lista de mundos puede ser más larga que la ventana: las demás pantallas
        // caben enteras y se dibujan sin ventana ni barra de scroll.
        self.menu
            .set_scrollable(matches!(self.screen, Some(Screen::Worlds)));
        if self.menu_screen != self.screen {
            self.menu.reset_focus();
            self.menu_screen = self.screen;
        }
        self.menu.set_rows(rows);
    }

    /// Filas de la pantalla de progreso mientras se prepara la red de ríos en segundo plano.
    fn loading_rivers_rows(&self) -> Vec<ui::Row> {
        let world_label = self
            .args
            .save_dir
            .as_deref()
            .map(world_display_name)
            .unwrap_or_else(|| format!("{:?}", self.args.kind));
        let progress = self.river_bake.as_ref().map_or(
            vx_core::gen::hydro::BakeProgress {
                stage: vx_core::gen::hydro::BakeStage::Done,
                permille: 1000,
                stage_done: 1,
                stage_total: 1,
            },
            |task| task.last_progress,
        );
        let pct = progress.percent();
        vec![
            ui::Row::title("Preparando ríos"),
            ui::Row::text(format!("{world_label} · semilla {}", self.args.seed)),
            ui::Row::progress(
                progress.stage.label_es(),
                format!("{pct}%"),
                progress.fraction(),
            ),
            ui::Row::text("Solo la primera vez: las siguientes cargas usarán la caché en disco."),
            ui::Row::button("cancelar", "Cancelar"),
        ]
    }

    /// Filas de la pantalla de inicio.
    fn home_rows(&self) -> Vec<ui::Row> {
        let count = self.worlds.len();
        let summary = match count {
            0 => String::from("No hay mundos todavía en mundos/."),
            1 => String::from("1 mundo en mundos/."),
            n => format!("{n} mundos en mundos/."),
        };
        let mut rows = vec![
            ui::Row::title(TITLE),
            ui::Row::button("jugar", "Jugar"),
            ui::Row::button("crear", "Crear mundo"),
            ui::Row::button("ajustes", "Ajustes"),
            ui::Row::button("salir", "Salir"),
            ui::Row::text(summary),
            ui::Row::text("Flechas: elegir · Intro: aceptar · Esc: volver"),
        ];
        if let Some(notice) = &self.notice {
            rows.push(ui::Row::text(notice.clone()));
        }
        rows
    }

    /// Filas de la lista de mundos: una por mundo, con su tipo y sus ríos.
    fn worlds_rows(&self) -> Vec<ui::Row> {
        let mut rows = vec![ui::Row::title("Tus mundos")];
        if self.worlds.is_empty() {
            rows.push(ui::Row::text(
                "No hay mundos todavía. Vuelve al inicio y elige «Crear mundo».",
            ));
        } else {
            for entry in &self.worlds {
                // Un mundo que no se puede abrir lo dice en vez de su tipo: el detalle solo
                // tiene la mitad del ancho y el tipo se ve al elegirlo.
                let detail = entry.compat.list_tag().map_or_else(
                    || {
                        if entry.meta.mode.is_creative() {
                            format!("Creativo · {}", entry.meta.kind.label())
                        } else {
                            format!(
                                "{} · {}",
                                entry.meta.kind.label(),
                                if entry.meta.rivers {
                                    "ríos"
                                } else {
                                    "sin ríos"
                                }
                            )
                        }
                    },
                    str::to_owned,
                );
                rows.push(ui::Row::item(entry.meta.name.clone(), detail));
            }
        }
        rows.push(ui::Row::button("volver", "Volver"));
        rows.push(ui::Row::text(
            "Flechas o rueda: recorrer · Intro: elegir un mundo",
        ));
        rows
    }

    /// Filas de las acciones del mundo elegido.
    fn world_actions_rows(&self) -> Vec<ui::Row> {
        let Some(entry) = self.selected_entry() else {
            return vec![
                ui::Row::title("Mundos"),
                ui::Row::button("volver", "Volver"),
            ];
        };
        let mut rows = vec![
            ui::Row::title(entry.meta.name.clone()),
            ui::Row::text(entry.summary()),
            ui::Row::text(entry.meta.mode.description()),
            ui::Row::text(format!("Semilla {}.", entry.meta.seed)),
        ];
        if let Some(created) = &entry.meta.created {
            rows.push(ui::Row::text(format!("Creado el {created} (UTC).")));
        }
        if entry.meta.rivers {
            rows.push(ui::Row::text(
                "Ríos visibles en ×1, ×2/×4 y en el horizonte.",
            ));
        }
        if let Some(message) = entry.compat.message(&entry.meta.name) {
            rows.push(ui::Row::text(message));
        }
        rows.push(ui::Row::button("entrar", "Entrar"));
        rows.push(ui::Row::button("borrar", "Borrar"));
        rows.push(ui::Row::button("volver", "Volver"));
        // El aviso de «Entrar» repite el motivo que la ficha ya enseña: solo se añade si
        // dice otra cosa.
        let shown = entry.compat.message(&entry.meta.name);
        if let Some(notice) = self.notice.as_ref().filter(|n| shown.as_ref() != Some(*n)) {
            rows.push(ui::Row::text(notice.clone()));
        }
        rows
    }

    /// Filas de «Crear mundo», con el valor en curso de cada campo.
    fn create_rows(&self) -> Vec<ui::Row> {
        let mut rows = vec![
            ui::Row::title("Crear mundo"),
            ui::Row::choice("modo", "Modo de juego", self.draft.mode.label()),
            ui::Row::text(self.draft.mode.description()),
            ui::Row::field("nombre", "Nombre", self.field_value(Field::Name)),
            ui::Row::field("semilla", "Semilla", self.field_value(Field::Seed)),
            ui::Row::choice("tipo", "Tipo de mundo", self.draft.kind.label()),
            ui::Row::text(self.draft.kind.description()),
            ui::Row::toggle("rios", "Ríos", self.draft.rivers),
            ui::Row::text("Estas opciones se guardan con el mundo."),
            ui::Row::button("crear", "Crear"),
            ui::Row::button("cancelar", "Cancelar"),
            ui::Row::text("Intro confirma el campo · Esc descarta · semilla vacía = al azar"),
        ];
        if let Some(notice) = &self.notice {
            rows.push(ui::Row::text(notice.clone()));
        }
        rows
    }

    /// Filas de la confirmación de borrado, con el nombre del mundo.
    fn delete_rows(&self) -> Vec<ui::Row> {
        let name = self
            .selected_entry()
            .map_or("este mundo", |entry| entry.meta.name.as_str());
        let mut rows = vec![
            ui::Row::title("Borrar mundo"),
            ui::Row::text(format!(
                "Se borrará para siempre «{name}» y su partida de mundos/."
            )),
            ui::Row::text("No se puede deshacer."),
            ui::Row::button("borrar_siempre", "Borrar para siempre"),
            ui::Row::button("cancelar", "Cancelar"),
        ];
        if let Some(notice) = &self.notice {
            rows.push(ui::Row::text(notice.clone()));
        }
        rows
    }

    /// Filas del menú de pausa.
    fn pause_rows(&self) -> Vec<ui::Row> {
        let (label, hint) = if self.from_menu {
            (
                "Guardar y volver al inicio",
                "Guarda la partida y vuelve a la pantalla de inicio.",
            )
        } else if self.args.save_dir.is_some() {
            ("Guardar y salir", "Guarda la partida y cierra el juego.")
        } else {
            (
                "Guardar y salir",
                "Esta sesión no guarda partida: cierra el juego.",
            )
        };
        let mut rows = vec![
            ui::Row::title("Pausa"),
            ui::Row::button("volver", "Volver al juego"),
            ui::Row::button("ajustes", "Ajustes"),
            ui::Row::button("salir", label),
            ui::Row::text(hint),
            ui::Row::text("Esc vuelve al juego."),
        ];
        if self.args.creative {
            rows.insert(2, ui::Row::button("inventario", "Inventario creativo (I)"));
        }
        rows
    }

    /// Filas de la pantalla de ajustes, con los valores en uso.
    fn settings_rows(&self) -> Vec<ui::Row> {
        let clouds = self
            .args
            .clouds
            .unwrap_or(vx_render::clouds::CloudMode::Off);
        let mut rows = vec![
            ui::Row::title("Ajustes"),
            ui::Row::choice(
                "calidad",
                "Calidad gráfica",
                self.args
                    .graphics_preset
                    .map_or("sin preset", graphics::GraphicsPreset::name),
            ),
            ui::Row::choice(
                "distancia",
                "Distancia de detalle",
                format!("{} columnas", self.args.radius),
            ),
            ui::Row::slider(
                "campo_vision",
                "Campo de visión",
                format!("{:.0}°", self.fov_deg),
                fraction_of(self.fov_deg, settings::FOV_RANGE),
            ),
            ui::Row::slider(
                "sensibilidad",
                "Sensibilidad del ratón",
                format!("x{:.2}", self.sensitivity),
                fraction_of(self.sensitivity, settings::SENSITIVITY_RANGE),
            ),
            ui::Row::choice("nubes", "Nubes", cloud_label(clouds)),
        ];
        if self.args.atmosphere {
            rows.push(ui::Row::toggle("niebla", "Niebla", self.fog_on()));
        } else if self.menu_session {
            rows.push(ui::Row::text("La niebla se elige dentro de un mundo."));
        } else {
            rows.push(ui::Row::text(
                "Niebla: no disponible, esta sesión arrancó sin atmósfera.",
            ));
        }
        rows.push(ui::Row::toggle("hud", "Mostrar HUD", self.hud.visible));
        rows.push(ui::Row::button("hecho", "Hecho"));
        rows.push(ui::Row::text(if self.menu_session {
            "La calidad y la distancia se aplicarán al crear o abrir un mundo."
        } else {
            "La calidad y la distancia se aplican al reiniciar el mundo; el reinicio conserva la posición y la hora."
        }));
        rows.push(ui::Row::text(
            "Los ajustes se guardan en ajustes.txt al salir de esta pantalla.",
        ));
        rows
    }

    /// Tecla con una pantalla abierta. Devuelve `true` si hay una transición pendiente o
    /// hay que cerrar el bucle de eventos.
    pub(crate) fn ui_key(&mut self, event: &KeyEvent) -> bool {
        if !event.state.is_pressed() {
            return false;
        }
        if self.screen == Some(Screen::Creative) {
            self.creative_key(event);
            return false;
        }
        // Un campo de texto abierto se queda con el teclado: escribe, borra y se cierra con
        // Intro o Esc, sin mover el foco ni activar filas.
        if self.editing.is_some() {
            self.edit_key(event);
            return false;
        }
        // Páginas de la lista (solo tiene efecto en una lista desplazable).
        match event.logical_key {
            Key::Named(NamedKey::PageUp) => {
                self.menu.page(-1, self.viewport);
                return false;
            }
            Key::Named(NamedKey::PageDown) => {
                self.menu.page(1, self.viewport);
                return false;
            }
            _ => {}
        }
        let Some(key) = nav_key(event, self.modifiers) else {
            return false;
        };
        // Mantener Intro o Esc pulsados no repite la acción; las flechas sí pueden repetir.
        if event.repeat && matches!(key, ui::NavKey::Accept | ui::NavKey::Back) {
            return false;
        }
        match self.menu.key(key) {
            Some(ui::Action::Back) => self.ui_back(),
            Some(ui::Action::Activate(id)) => self.ui_activate(id),
            Some(ui::Action::ActivateItem(index)) => self.ui_activate_item(index),
            Some(ui::Action::Step { id, delta }) => self.ui_step(id, delta),
            Some(ui::Action::SetFraction { id, fraction }) => {
                self.ui_set_fraction(id, fraction);
                false
            }
            None => false,
        }
    }

    /// Vuelve a la pantalla anterior y aplica los efectos de abandonar la actual.
    /// Devuelve `true` si el bucle de eventos debe tramitar el cierre.
    pub(crate) fn ui_back(&mut self) -> bool {
        let Some(screen) = self.screen else {
            return false;
        };
        if screen == Screen::Settings {
            self.save_settings();
        }
        match screen.back_action(self.menu_session) {
            BackAction::Stay => {}
            BackAction::Open(Screen::Home) => self.open_home(),
            BackAction::Open(Screen::Pause) => self.back_to_pause(),
            BackAction::Open(target) => {
                self.screen = Some(target);
                self.notice = None;
                self.rebuild_menu();
            }
            BackAction::Resume => self.close_pause(),
            BackAction::CancelRiverBake => {
                self.cancel_river_bake();
                return true;
            }
        }
        false
    }

    /// Activa una fila (botón, campo, casilla o selector). Devuelve `true` si hay que salir.
    pub(crate) fn ui_activate(&mut self, id: ui::Id) -> bool {
        if let Some(field) = self.editing {
            let field_id = match field {
                Field::Name => "nombre",
                Field::Seed => "semilla",
            };
            if id == field_id {
                return false;
            }
            self.commit_edit();
        }
        match (self.screen, id) {
            (Some(Screen::Home), "jugar") => {
                self.open_worlds();
                false
            }
            (Some(Screen::Home), "crear") => {
                self.open_create();
                false
            }
            (Some(Screen::Home), "ajustes") => {
                self.open_settings();
                false
            }
            (Some(Screen::Home), "salir") => {
                println!("[menu] saliendo de la pantalla de inicio");
                true
            }
            (Some(Screen::Worlds | Screen::WorldActions | Screen::Pause), "volver")
            | (
                Some(Screen::CreateWorld | Screen::DeleteWorld | Screen::LoadingRivers),
                "cancelar",
            )
            | (Some(Screen::Settings), "hecho") => self.ui_back(),
            (Some(Screen::WorldActions), "entrar") => self.enter_selected(),
            (Some(Screen::WorldActions), "borrar") => {
                self.open_delete();
                false
            }
            (Some(Screen::CreateWorld), "crear") => self.create_world(),
            (Some(Screen::CreateWorld), "nombre") => {
                self.start_edit(Field::Name);
                false
            }
            (Some(Screen::CreateWorld), "semilla") => {
                self.start_edit(Field::Seed);
                false
            }
            (Some(Screen::CreateWorld), "tipo") => {
                self.draft.kind = self.draft.kind.next(1);
                self.rebuild_menu();
                false
            }
            (Some(Screen::CreateWorld), "modo") => {
                self.draft.mode = self.draft.mode.next(1);
                self.rebuild_menu();
                false
            }
            (Some(Screen::CreateWorld), "rios") => {
                self.draft.rivers = !self.draft.rivers;
                self.rebuild_menu();
                false
            }
            (Some(Screen::DeleteWorld), "borrar_siempre") => {
                self.confirm_delete();
                false
            }
            (Some(Screen::Pause), "inventario") => {
                self.open_creative();
                false
            }
            (Some(Screen::Pause), "ajustes") => {
                self.open_settings();
                false
            }
            (Some(Screen::Pause), "salir") => {
                // Mismo cierre que la ventana: `main` guarda la partida al terminar el bucle.
                if self.from_menu {
                    println!("[menu] guardando la partida y volviendo al inicio");
                    // La siguiente sesión muestra el inicio en la misma ventana.
                    self.relaunch = Some(vec![
                        String::from("--width"),
                        self.args.width.to_string(),
                        String::from("--height"),
                        self.args.height.to_string(),
                    ]);
                } else if self.args.save_dir.is_some() {
                    println!("[menu] guardando la partida y saliendo");
                } else {
                    println!("[menu] saliendo (esta sesión no guarda partida)");
                }
                true
            }
            // Un clic en un selector cíclico lo avanza, igual que la flecha derecha.
            (Some(Screen::Settings), "calidad") => self.ui_step("calidad", 1),
            (Some(Screen::Settings), "distancia") => self.ui_step("distancia", 1),
            (Some(Screen::Settings), "nubes") => self.ui_step("nubes", 1),
            (Some(Screen::Settings), "niebla") => {
                self.set_fog(!self.fog_on());
                false
            }
            (Some(Screen::Settings), "hud") => {
                self.hud.visible = !self.hud.visible;
                self.rebuild_menu();
                false
            }
            _ => false,
        }
    }

    /// Fila de lista activada (por su orden entre las filas de lista).
    pub(crate) fn ui_activate_item(&mut self, index: usize) -> bool {
        match self.screen {
            Some(Screen::Worlds) => {
                self.open_world_actions(index);
                false
            }
            _ => false,
        }
    }

    /// Paso de una fila con las flechas. Devuelve `true` si el paso pide reiniciar.
    pub(crate) fn ui_step(&mut self, id: ui::Id, delta: i32) -> bool {
        match id {
            "calidad" => {
                let preset = next_preset(self.args.graphics_preset, delta);
                if self.args.graphics_preset == Some(preset) {
                    return false;
                }
                self.settings.graphics = Some(preset);
                // En la pantalla de inicio no hay mundo que reiniciar: el valor queda
                // guardado y se copia al mundo que se cree desde el menú.
                if self.menu_session {
                    self.args.graphics_preset = Some(preset);
                    self.save_settings();
                    println!(
                        "[ajustes] preset {}: se aplicará al crear o abrir un mundo",
                        preset.name()
                    );
                    self.rebuild_menu();
                    return false;
                }
                // Con el mismo reinicio que el comando `preset` de la consola.
                self.save_settings();
                println!(
                    "[ajustes] preset {}: se aplica al reiniciar el mundo",
                    preset.name()
                );
                self.request_relaunch_change(Relaunch::Preset(preset));
                true
            }
            "distancia" => {
                let radius = (self.args.radius + delta)
                    .clamp(settings::RADIUS_RANGE.0, settings::RADIUS_RANGE.1);
                if radius == self.args.radius {
                    return false;
                }
                self.settings.radius = Some(radius);
                if self.menu_session {
                    self.args.radius = radius;
                    self.save_settings();
                    println!(
                        "[ajustes] distancia {radius} columnas: se aplicará al crear o abrir un mundo"
                    );
                    self.rebuild_menu();
                    return false;
                }
                // Mismo camino que el comando `radius` de la consola: en caliente.
                self.save_settings();
                println!("[ajustes] distancia {radius} columnas: se aplica en caliente");
                self.request_relaunch_change(Relaunch::Radius(radius));
                false
            }
            "campo_vision" => {
                self.set_fov(self.fov_deg + delta as f32);
                false
            }
            "sensibilidad" => {
                self.set_sensitivity(self.sensitivity + 0.05 * delta as f32);
                false
            }
            "nubes" => {
                let current = self
                    .args
                    .clouds
                    .unwrap_or(vx_render::clouds::CloudMode::Off);
                self.set_clouds(next_cloud(current, delta))
            }
            "tipo" => {
                self.draft.kind = self.draft.kind.next(delta);
                self.rebuild_menu();
                false
            }
            "modo" => {
                self.draft.mode = self.draft.mode.next(delta);
                self.rebuild_menu();
                false
            }
            "rios" => {
                self.draft.rivers = !self.draft.rivers;
                self.rebuild_menu();
                false
            }
            "niebla" => {
                self.set_fog(!self.fog_on());
                false
            }
            "hud" => {
                self.hud.visible = !self.hud.visible;
                self.rebuild_menu();
                false
            }
            _ => false,
        }
    }

    /// Posición de un deslizador (clic o arrastre), en `0.0..=1.0`.
    fn ui_set_fraction(&mut self, id: ui::Id, fraction: f32) {
        let fraction = fraction.clamp(0.0, 1.0);
        match id {
            "campo_vision" => {
                let (lo, hi) = settings::FOV_RANGE;
                self.set_fov(lo + (hi - lo) * fraction);
            }
            "sensibilidad" => {
                let (lo, hi) = settings::SENSITIVITY_RANGE;
                self.set_sensitivity(lo + (hi - lo) * fraction);
            }
            _ => {}
        }
    }

    /// Ratón sobre una pantalla abierta: resalta la fila y arrastra el deslizador.
    pub(crate) fn ui_pointer(&mut self, position: [f32; 2]) {
        self.pointer = Some(position);
        if self.screen == Some(Screen::Creative) {
            self.creative.pointer(self.viewport, position);
            return;
        }
        let Some(action) = self.menu.pointer_moved(position, self.viewport) else {
            return;
        };
        if let ui::Action::SetFraction { id, fraction } = action {
            self.ui_set_fraction(id, fraction);
        }
    }

    /// Clic en una pantalla abierta. Devuelve `true` si hay que salir.
    pub(crate) fn ui_press(&mut self) -> bool {
        let Some(position) = self.pointer else {
            return false;
        };
        if self.screen == Some(Screen::Creative) {
            self.creative_click(position);
            return false;
        }
        match self.menu.press(position, self.viewport) {
            Some(ui::Action::Activate(id)) => self.ui_activate(id),
            Some(ui::Action::ActivateItem(index)) => self.ui_activate_item(index),
            Some(ui::Action::Step { id, delta }) => self.ui_step(id, delta),
            Some(ui::Action::SetFraction { id, fraction }) => {
                self.ui_set_fraction(id, fraction);
                false
            }
            Some(ui::Action::Back) | None => false,
        }
    }

    /// Suelta el botón del ratón: termina el arrastre de un deslizador.
    pub(crate) fn ui_release(&mut self) {
        self.menu.release();
    }

    /// Vuelve a la pantalla de inicio y limpia lo que quedó de otra pantalla.
    fn open_home(&mut self) {
        self.editing = None;
        self.editor.clear_input();
        self.notice = None;
        self.screen = Some(Screen::Home);
        self.rebuild_menu();
    }

    /// Abre la lista de mundos, releyendo `mundos/*/mundo.txt`.
    fn open_worlds(&mut self) {
        self.refresh_worlds();
        self.editing = None;
        self.notice = None;
        self.screen = Some(Screen::Worlds);
        self.rebuild_menu();
        println!(
            "[menu] {} mundo(s) en {}",
            self.worlds.len(),
            self.worlds_root.display()
        );
    }

    /// Reléela la carpeta de mundos. La lista es estable (nombre visible y carpeta) y las
    /// carpetas rotas se ignoran con un aviso en el registro.
    pub(crate) fn refresh_worlds(&mut self) {
        self.worlds = worlds::scan(&self.worlds_root);
    }

    /// Mundo elegido en la lista, si sigue existiendo.
    fn selected_entry(&self) -> Option<&worlds::Entry> {
        self.selected_world.and_then(|index| self.worlds.get(index))
    }

    /// Abre las acciones del mundo `index` de la lista.
    fn open_world_actions(&mut self, index: usize) {
        if index >= self.worlds.len() {
            return;
        }
        self.selected_world = Some(index);
        self.notice = None;
        self.screen = Some(Screen::WorldActions);
        self.rebuild_menu();
    }

    /// Abre el formulario de «Crear mundo» con sus valores de serie.
    fn open_create(&mut self) {
        self.draft = Draft::default();
        self.editing = None;
        self.editor.clear_input();
        self.notice = None;
        self.screen = Some(Screen::CreateWorld);
        self.rebuild_menu();
        // El modo encabeza el formulario. Mantén el nombre como primer campo de escritura.
        self.menu.key(ui::NavKey::Next);
    }

    /// Abre la confirmación de borrado del mundo elegido.
    fn open_delete(&mut self) {
        if self.selected_entry().is_none() {
            return;
        }
        self.notice = None;
        self.screen = Some(Screen::DeleteWorld);
        self.rebuild_menu();
    }

    /// Valor que se muestra en un campo de texto: lo que se está escribiendo (con el cursor
    /// al final) o el valor guardado. La semilla vacía se anuncia como «al azar».
    fn field_value(&self, field: Field) -> String {
        if self.editing == Some(field) {
            let typed = self.editor.input();
            return if typed.is_empty() {
                String::from("_")
            } else {
                fit_field_value(&format!("{typed}_"))
            };
        }
        match field {
            Field::Name => fit_field_value(&self.draft.name),
            Field::Seed if self.draft.seed.trim().is_empty() => String::from("al azar"),
            Field::Seed => fit_field_value(&self.draft.seed),
        }
    }

    /// Abre la edición de un campo con el editor de la consola.
    fn start_edit(&mut self, field: Field) {
        let current = match field {
            Field::Name => self.draft.name.clone(),
            Field::Seed => self.draft.seed.clone(),
        };
        self.editor.clear_input();
        self.editor.type_text(&current);
        self.editing = Some(field);
        self.notice = None;
        self.rebuild_menu();
    }

    /// Guarda lo escrito en el borrador y cierra la edición.
    fn commit_edit(&mut self) {
        let Some(field) = self.editing.take() else {
            return;
        };
        let text = self.editor.input().trim().to_owned();
        self.editor.clear_input();
        match field {
            Field::Name => self.draft.name = text,
            Field::Seed => self.draft.seed = text,
        }
        self.rebuild_menu();
    }

    /// Descarta lo escrito y cierra la edición.
    fn cancel_edit(&mut self) {
        self.editing = None;
        self.editor.clear_input();
        self.rebuild_menu();
    }

    /// Tecla de un campo de texto: Intro/Tabulador confirman, Esc descarta y el resto escribe
    /// (con Retroceso). Se rehacen las filas para que el valor se vea mientras se escribe.
    fn edit_key(&mut self, event: &KeyEvent) {
        match &event.logical_key {
            Key::Named(NamedKey::Escape) => self.cancel_edit(),
            Key::Named(NamedKey::Enter) | Key::Named(NamedKey::Tab) => self.commit_edit(),
            Key::Named(NamedKey::Backspace) => {
                self.editor.backspace();
                self.rebuild_menu();
            }
            _ => {
                if let Some(text) = &event.text {
                    let before = self.editor.input().chars().count();
                    self.editor.type_text(text);
                    if self.editor.input().chars().count() != before {
                        self.rebuild_menu();
                    }
                }
            }
        }
    }

    /// «Crear»: escribe la carpeta y `mundo.txt` y entra en el mundo como «Entrar».
    ///
    /// La semilla vacía se sortea con el reloj; un texto no numérico se convierte con
    /// `worlds::seed_from_text` (determinista y documentado). La semilla resultante se
    /// escribe en `mundo.txt` y se queda en el formulario.
    fn create_world(&mut self) -> bool {
        let name = worlds::clean_name(&self.draft.name);
        if name.is_empty() {
            self.notice = Some(String::from("El nombre no puede estar vacío."));
            self.rebuild_menu();
            return false;
        }
        let seed = if self.draft.seed.trim().is_empty() {
            worlds::seed_from_clock()
        } else {
            worlds::seed_from_text(&self.draft.seed)
        };
        let meta = worlds::WorldMeta::new(name, seed, self.draft.kind, self.draft.rivers)
            .with_mode(self.draft.mode);
        let dir = match worlds::create(&self.worlds_root, &meta) {
            Ok(dir) => dir,
            Err(error) => {
                self.notice = Some(format!("No se pudo crear el mundo: {error}"));
                self.rebuild_menu();
                return false;
            }
        };
        println!(
            "[menu] creado {} | semilla {} | {} | {} | {}",
            dir.display(),
            meta.seed,
            meta.kind.key(),
            meta.mode.key(),
            if meta.rivers { "ríos" } else { "sin ríos" }
        );
        // Los ajustes del menú se copian al mundo nuevo: la calidad y la distancia de esta
        // sesión valen dentro desde la primera vez. Si ya existieran (no es el caso de una
        // carpeta nueva), no se pisan.
        let settings_path = dir.join(settings::FILE_NAME);
        if !settings_path.exists() {
            if let Err(error) = self.settings_for_new_world().save(&settings_path) {
                eprintln!("[menu] no se pudieron copiar los ajustes: {error}");
            }
        }
        self.draft.seed = meta.seed.to_string();
        self.refresh_worlds();
        match self
            .worlds
            .iter()
            .find(|entry| entry.path(&self.worlds_root) == dir)
            .cloned()
        {
            Some(entry) => self.enter_world(&entry),
            None => {
                self.notice = Some(format!(
                    "El mundo se creó en {} pero no se pudo leer su mundo.txt.",
                    dir.display()
                ));
                self.rebuild_menu();
                false
            }
        }
    }

    /// «Entrar» del mundo elegido: pide abrirlo con su carpeta, semilla, tipo y ríos.
    pub(crate) fn enter_selected(&mut self) -> bool {
        let Some(entry) = self.selected_entry().cloned() else {
            return false;
        };
        self.enter_world(&entry)
    }

    /// Solicita una transición al mundo elegido dentro del proceso.
    ///
    /// Si el mundo es incompatible o el guardado está dañado, conserva la pantalla de
    /// acciones y muestra el motivo. Se comprueba de nuevo porque el guardado pudo cambiar
    /// después de leer la lista.
    fn enter_world(&mut self, entry: &worlds::Entry) -> bool {
        let compat = worlds::check_compat(&entry.path(&self.worlds_root), &entry.meta);
        if let Some(message) = compat.message(&entry.meta.name) {
            eprintln!("[menu] {message}");
            self.notice = Some(message);
            if let Some(index) = self
                .worlds
                .iter()
                .position(|candidate| candidate.folder == entry.folder)
            {
                self.worlds[index].compat = compat;
                self.selected_world = Some(index);
                self.screen = Some(Screen::WorldActions);
            }
            self.rebuild_menu();
            return false;
        }
        let argv = worlds::enter_argv(&self.worlds_root, entry);
        println!(
            "[menu] abriendo «{}» (semilla {}): {}",
            entry.meta.name,
            entry.meta.seed,
            argv.join(" ")
        );
        self.relaunch = Some(argv);
        true
    }

    /// «Borrar para siempre»: borra solo dentro de `mundos/` (lo comprueba `worlds::delete`)
    /// y vuelve a la lista.
    fn confirm_delete(&mut self) {
        let Some(entry) = self.selected_entry().cloned() else {
            return;
        };
        match worlds::delete(&self.worlds_root, &entry.folder) {
            Ok(()) => {
                println!(
                    "[menu] borrado {} («{}») para siempre",
                    entry.folder, entry.meta.name
                );
                self.refresh_worlds();
                self.selected_world = None;
                self.notice = None;
                self.screen = Some(Screen::Worlds);
                self.rebuild_menu();
            }
            Err(error) => {
                self.notice = Some(format!("No se pudo borrar: {error}"));
                self.rebuild_menu();
            }
        }
    }

    /// Cambia el modo de nubes en caliente con la misma lógica que el comando `clouds`.
    /// Devuelve `true` si la sesión no tenía nubes y hay que reiniciar para tenerlas.
    pub(crate) fn set_clouds(&mut self, mode: vx_render::clouds::CloudMode) -> bool {
        self.run_clouds(mode);
        self.rebuild_menu();
        self.relaunch.is_some()
    }

    /// Cambia el campo de visión en caliente (se usa en el frame siguiente).
    fn set_fov(&mut self, value: f32) {
        let (lo, hi) = settings::FOV_RANGE;
        self.fov_deg = value.clamp(lo, hi).round();
        self.rebuild_menu();
    }

    /// Cambia la sensibilidad del ratón en caliente.
    pub(crate) fn set_sensitivity(&mut self, value: f32) {
        let (lo, hi) = settings::SENSITIVITY_RANGE;
        self.sensitivity = (value.clamp(lo, hi) * 100.0).round() / 100.0;
        if let Some(play) = self.play.as_mut() {
            play.set_sensitivity(first_person::MOUSE_SENSITIVITY * f64::from(self.sensitivity));
        }
        self.rebuild_menu();
    }

    /// La niebla está encendida (los pasos «normal» y «poca» de la tecla N lo están).
    pub(crate) fn fog_on(&self) -> bool {
        self.fog_step + 1 < FOG_STEPS.len()
    }

    /// Enciende o apaga la niebla con el mismo camino que el comando `fog` de la consola.
    fn set_fog(&mut self, on: bool) {
        let command = if on {
            console::FogCommand::On
        } else {
            console::FogCommand::Off
        };
        self.run_fog(command);
        self.rebuild_menu();
    }

    /// Foto de los ajustes que se escribe en `ajustes.txt`.
    ///
    /// «Calidad» y «distancia» solo se guardan si el jugador las eligió en esta pantalla (si
    /// no, mandan el flag o el preset de siempre); el resto se guarda con el valor en uso.
    fn current_settings(&self) -> settings::Settings {
        settings::Settings {
            graphics: self.settings.graphics,
            radius: self.settings.radius,
            fov: self.fov_deg,
            sensitivity: self.sensitivity,
            clouds: self.args.clouds,
            fog: self.fog_on(),
            hud: self.hud.visible,
        }
    }

    /// Ajustes que se copian al crear un mundo desde el menú: los del menú más la calidad y
    /// la distancia **efectivas** de esta sesión (las de los flags o las de `ajustes.txt`),
    /// para que el mundo nuevo se vea como el menú del que salió.
    fn settings_for_new_world(&self) -> settings::Settings {
        let mut settings = self.current_settings();
        if settings.graphics.is_none() {
            settings.graphics = self.args.graphics_preset;
        }
        if settings.radius.is_none() {
            settings.radius = Some(self.args.radius);
        }
        settings
    }

    /// Escribe `ajustes.txt`; un fallo se avisa y no interrumpe el juego.
    fn save_settings(&mut self) {
        let settings = self.current_settings();
        match settings.save(&self.settings_path) {
            Ok(()) => println!("[ajustes] guardados en {}", self.settings_path.display()),
            Err(error) => eprintln!(
                "[ajustes] no se pudieron guardar en {}: {error}",
                self.settings_path.display()
            ),
        }
        self.settings = settings;
    }
}

#[cfg(test)]
mod creative_tests {
    use super::*;

    fn temp_root(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "vx-game-screens-creative-{}-{tag}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("carpeta temporal");
        dir
    }

    fn menu_app(root: &std::path::Path) -> App {
        let (args, _) = crate::parse_args(vec![String::from("vx-game")]);
        let mut app = App::new(args);
        app.menu_session = true;
        app.worlds_root = root.to_path_buf();
        app.viewport = (1280, 720);
        app.settings_path = root.join(settings::FILE_NAME);
        app.play = Some(first_person::FirstPerson::new([1.0, 20.0, 2.0], 0.0, 0.0));
        app.screen = Some(Screen::Home);
        app.rebuild_menu();
        app
    }

    #[test]
    fn crear_mundo_permite_elegir_creativo_y_lo_persiste() {
        let root = temp_root("crear-creativo");
        let mut app = menu_app(&root);

        assert_eq!(Draft::default().mode, worlds::WorldMode::Classic);
        app.ui_activate("crear");
        assert_eq!(app.screen, Some(Screen::CreateWorld));
        assert_eq!(app.draft.mode, worlds::WorldMode::Classic);

        let layout = app.menu.layout((1280, 720));
        assert!(
            layout
                .rows
                .iter()
                .any(|row| row.lines.iter().any(|line| line == "Modo de juego")),
            "el selector de modo debe ser visible"
        );
        assert!(
            app.menu.layout((640, 360)).panel.h <= 360.0,
            "el formulario debe caber en 640x360"
        );

        app.ui_activate("modo");
        assert_eq!(app.draft.mode, worlds::WorldMode::Creative);
        app.ui_step("modo", -1);
        assert_eq!(app.draft.mode, worlds::WorldMode::Classic);
        app.ui_step("modo", 1);
        assert_eq!(app.draft.mode, worlds::WorldMode::Creative);

        app.draft.name = String::from("Mi taller");
        app.draft.seed = String::from("12345");
        assert!(app.ui_activate("crear"));

        let dir = root.join("mi-taller");
        let meta = worlds::read_meta(&dir).expect("mundo.txt creativo");
        assert_eq!(meta.mode, worlds::WorldMode::Creative);
        let argv = app
            .relaunch
            .clone()
            .expect("relanzamiento del mundo creado");
        assert!(argv.iter().any(|arg| arg == "--creativo"), "{argv:?}");

        // Al volver al formulario de creación se restablece el modo clásico por defecto.
        app.open_create();
        assert_eq!(app.draft.mode, worlds::WorldMode::Classic);
    }

    #[test]
    fn la_lista_y_la_ficha_muestran_el_modo_sin_truncar_creativo() {
        let root = temp_root("lista-ficha");
        let creative = worlds::WorldMeta::new("Taller", 5, worlds::WorldType::Landscape, true)
            .with_mode(worlds::WorldMode::Creative);
        let classic = worlds::WorldMeta::new("Aldea", 6, worlds::WorldType::Classic, true);
        worlds::create(&root, &creative).expect("creativo");
        worlds::create(&root, &classic).expect("clásico");

        let mut app = menu_app(&root);
        app.ui_activate("jugar");
        let layout = app.menu.layout(app.viewport);
        assert_eq!(layout.rows[1].lines[0], "Aldea");
        assert_eq!(layout.rows[1].detail.as_deref(), Some("Clásico · ríos"));
        assert_eq!(layout.rows[2].lines[0], "Taller");
        assert_eq!(layout.rows[2].detail.as_deref(), Some("Creativo · Paisaje"));

        app.ui_activate_item(1);
        assert_eq!(app.screen, Some(Screen::WorldActions));
        let lines: Vec<String> = app
            .menu
            .layout(app.viewport)
            .rows
            .iter()
            .map(|row| row.lines.join(" "))
            .collect();
        assert!(
            lines.iter().any(|line| line.contains("Creativo")),
            "{lines:?}"
        );
        assert!(
            lines.iter().any(|line| line.contains("bloques ilimitados")),
            "{lines:?}"
        );
    }

    #[test]
    fn pausa_y_ajustes_no_permiten_cambiar_el_modo() {
        let root = temp_root("sin-cambio-en-partida");
        let mut app = menu_app(&root);
        app.menu_session = false;

        app.open_pause();
        assert!(
            !app.pause_rows().iter().any(|row| row.id() == Some("modo")),
            "pausa no debe exponer selector de modo"
        );
        app.open_settings();
        assert!(
            !app.settings_rows()
                .iter()
                .any(|row| row.id() == Some("modo")),
            "ajustes no debe exponer selector de modo"
        );
    }
}
