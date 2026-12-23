//! Sonido breve del bucle jugable (`JG-10`): catálogo de efectos generados en memoria y un
//! único stream de salida, opcional.
//!
//! - **Un solo dispositivo/stream** por partida: el backend lo abre una vez y lo conserva.
//! - **Sin decodificar ni abrir nada por evento**: los clips se generan una vez, después de
//!   abrir el dispositivo, y se reutilizan como `Arc<[f32]>`.
//! - **Voces acotadas**: como mucho cuatro suenan a la vez; si todas están ocupadas, el
//!   evento nuevo se descarta en vez de encolarse sin límite.
//! - **Sin dispositivo válido** la sesión sigue: `Audio::play` no hace nada.
//!
//! Añade cada efecto como una entrada de `cue_catalog!` con su nombre y su receta. Usa
//! `triggers` para los efectos ligados a una confirmación de bloques. Para otras acciones,
//! como caminar, omite `triggers` y llama a `audio.play(Cue::Nuevo)` desde esa acción.
//!
//! Windows y macOS compilan la salida por defecto; Linux solo con `audio-linux` porque
//! `cpal` usa ALSA y exige sus cabeceras. El resto de targets juega en silencio.

use crate::inventory::PendingOutcome;

macro_rules! cue_catalog {
    ($backend:meta; $($name:ident => { $(triggers: $triggers:pat,)? recipe: $recipe:expr $(,)? }),+ $(,)?) => {
        /// Efecto corto del juego.
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        #[repr(usize)]
        pub enum Cue {
            $(
                #[doc = concat!("Efecto `", stringify!($name), "`.")]
                $name,
            )+
        }

        impl Cue {
            /// Todos los efectos en el mismo orden que sus discriminantes.
            #[cfg(any($backend, test))]
            pub const ALL: &'static [Self] = &[$(Self::$name),+];

            // La receta solo existe donde hay backend o pruebas de catálogo: en un build
            // sin audio no queda código muerto.
            #[cfg(any($backend, test))]
            fn spec(self) -> &'static bank::ClipSpec {
                match self {
                    $(Self::$name => &$recipe,)+
                }
            }
        }

        /// Efecto de una edición del jugador que la autoridad acaba de confirmar.
        pub fn cue_for(outcome: PendingOutcome) -> Option<Cue> {
            match outcome {
                $($($triggers => Some(Cue::$name),)?)+
                _ => None,
            }
        }
    };
}

cue_catalog! {
    any(windows, target_os = "macos", all(feature = "audio-linux", target_os = "linux"));
    BlockBreak => {
        triggers: PendingOutcome::Granted(_) | PendingOutcome::GrantLost(_),
        recipe: bank::ClipSpec {
            millis: 120,
            partials: &[
                bank::Partial {
                    hz: 96.0,
                    gain: 0.55,
                },
                bank::Partial {
                    hz: 192.0,
                    gain: 0.22,
                },
            ],
            noise: 0.35,
            decay: 2.2,
            gain: 0.65,
        },
    },
    BlockPlace => {
        triggers: PendingOutcome::Consumed(_) | PendingOutcome::ConsumeLost(_),
        recipe: bank::ClipSpec {
            millis: 75,
            partials: &[
                bank::Partial {
                    hz: 392.0,
                    gain: 0.45,
                },
                bank::Partial {
                    hz: 784.0,
                    gain: 0.16,
                },
            ],
            noise: 0.08,
            decay: 3.4,
            gain: 0.55,
        },
    },
}

/// Sonido del juego: el backend (con su stream y sus voces) o nada.
pub struct Audio {
    backend: Option<backend::Backend>,
    #[cfg(test)]
    played: Vec<Cue>,
}

impl Audio {
    /// Prepara el sonido. En pruebas nunca se abre un dispositivo ni se sintetiza nada;
    /// sin dispositivo se juega en silencio.
    pub fn new() -> Self {
        Self {
            backend: if cfg!(test) {
                None
            } else {
                backend::Backend::open()
            },
            #[cfg(test)]
            played: Vec::new(),
        }
    }

    /// Reproduce un efecto si hay salida. Nunca bloquea ni espera al audio.
    pub fn play(&mut self, cue: Cue) {
        #[cfg(test)]
        self.played.push(cue);
        if let Some(backend) = &mut self.backend {
            backend.play(cue);
        }
    }

    /// Ajusta el clima ambiental continuo (`0..=1` por canal) sin bloquear.
    pub(crate) fn weather(&mut self, rain: f32, snow: f32, wind: f32, shelter: f32) {
        if let Some(backend) = &mut self.backend {
            backend.weather(rain, snow, wind, shelter);
        }
    }

    /// Dispara un trueno procedural sin bloquear; el llamador aplica el retraso por distancia.
    pub(crate) fn thunder(&mut self, seed: u32, gain: f32, pan: f32, distance: f32) {
        if let Some(backend) = &mut self.backend {
            backend.thunder(seed, gain, pan, distance);
        }
    }

    /// Efectos reproducidos desde la última llamada (solo en pruebas).
    #[cfg(test)]
    pub fn take_played(&mut self) -> Vec<Cue> {
        std::mem::take(&mut self.played)
    }
}

/// Síntesis climática en tiempo real. Se compila donde hay backend o en pruebas.
#[cfg(any(
    windows,
    target_os = "macos",
    all(feature = "audio-linux", target_os = "linux"),
    test
))]
mod weather;

/// Recetas y síntesis. Solo se compila donde hay backend o para las pruebas del catálogo.
#[cfg(any(
    windows,
    target_os = "macos",
    all(feature = "audio-linux", target_os = "linux"),
    test
))]
mod bank {
    use std::sync::Arc;

    use super::Cue;

    /// Frecuencia de muestreo de los clips generados (mono).
    pub const CLIP_RATE: u32 = 44_100;
    const TAU: f32 = std::f32::consts::TAU;

    /// Una componente senoidal de un efecto.
    #[derive(Clone, Copy, Debug)]
    pub struct Partial {
        /// Frecuencia en hercios.
        pub hz: f32,
        /// Amplitud relativa.
        pub gain: f32,
    }

    /// Datos de un efecto: todo lo que necesita el sintetizador, sin ficheros ni decodificación.
    #[derive(Clone, Copy, Debug)]
    pub struct ClipSpec {
        /// Duración en milisegundos.
        pub millis: u16,
        /// Componentes tonales.
        pub partials: &'static [Partial],
        /// Mezcla de ruido determinista (`0.0..=1.0`).
        pub noise: f32,
        /// Exponente de caída de la envolvente (mayor = más seco).
        pub decay: f32,
        /// Ganancia final.
        pub gain: f32,
    }

    /// Genera las muestras mono de `spec` de forma determinista.
    pub fn render(spec: &ClipSpec) -> Vec<f32> {
        let len = usize::from(spec.millis) * CLIP_RATE as usize / 1000;
        let seconds = len as f32 / CLIP_RATE as f32;
        let mut seed = 0x51ED_2701_u32;
        (0..len)
            .map(|index| {
                let t = index as f32 / CLIP_RATE as f32;
                let envelope = (1.0 - t / seconds).max(0.0).powf(spec.decay);
                // Ataque corto para que el clip no empiece con un chasquido.
                let attack = (t / 0.003).min(1.0);
                let tone: f32 = spec
                    .partials
                    .iter()
                    .map(|partial| (TAU * partial.hz * t).sin() * partial.gain)
                    .sum();
                seed ^= seed << 13;
                seed ^= seed >> 17;
                seed ^= seed << 5;
                let noise = (seed as f32 / u32::MAX as f32 * 2.0 - 1.0) * spec.noise;
                ((tone + noise) * envelope * attack * spec.gain).clamp(-1.0, 1.0)
            })
            .collect()
    }

    /// Clips ya generados, listos para reutilizar sin volver a sintetizar.
    pub struct Catalog {
        clips: Box<[Arc<[f32]>]>,
    }

    impl Catalog {
        /// Genera una vez todos los efectos del registro.
        pub fn generate() -> Self {
            let clips = Cue::ALL
                .iter()
                .copied()
                .map(|cue| Arc::from(render(cue.spec())))
                .collect();
            Self { clips }
        }

        pub(super) fn clip(&self, cue: Cue) -> &Arc<[f32]> {
            // El mismo registro genera los discriminantes y el orden de los clips.
            &self.clips[cue as usize]
        }
    }
}

// Backend real en Windows/macOS y en Linux solo con `audio-linux`.
#[cfg(any(
    windows,
    target_os = "macos",
    all(feature = "audio-linux", target_os = "linux")
))]
mod backend {
    use std::num::NonZero;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;
    use std::time::Duration;

    use rodio::mixer::Mixer;
    use rodio::{ChannelCount, DeviceSinkBuilder, MixerDeviceSink, SampleRate, Source};

    use super::bank::{Catalog, CLIP_RATE};
    use super::weather::{WeatherControl, WeatherSynth, SAMPLE_RATE as WEATHER_SAMPLE_RATE};
    use super::Cue;

    /// Voces simultáneas como máximo. Cuatro clips cortos caben de sobra y acotan la cola.
    const MAX_VOICES: usize = 4;

    /// Stream único y voces acotadas del juego.
    pub struct Backend {
        _sink: MixerDeviceSink,
        mixer: Mixer,
        catalog: Catalog,
        voices: [Arc<AtomicBool>; MAX_VOICES],
        weather: Arc<WeatherControl>,
    }

    impl Backend {
        /// Abre el dispositivo de salida por defecto; `None` si no hay uno válido.
        ///
        /// El catálogo se sintetiza **después** de abrir el dispositivo: sin audio no se
        /// hace ese trabajo.
        pub fn open() -> Option<Self> {
            let mut sink = match DeviceSinkBuilder::open_default_sink() {
                Ok(sink) => sink,
                Err(error) => {
                    eprintln!("[audio] sin dispositivo de salida: {error}; se juega en silencio");
                    return None;
                }
            };
            sink.log_on_drop(false);
            let mixer = sink.mixer().clone();
            Some(Self {
                _sink: sink,
                mixer,
                catalog: Catalog::generate(),
                voices: std::array::from_fn(|_| Arc::new(AtomicBool::new(false))),
                weather: Arc::new(WeatherControl::new()),
            })
        }

        /// Mezcla el clip en una voz libre; si no hay ninguna, descarta el evento.
        pub fn play(&mut self, cue: Cue) {
            let Some(index) = self
                .voices
                .iter()
                .position(|voice| !voice.load(Ordering::Acquire))
            else {
                return;
            };
            self.voices[index].store(true, Ordering::Release);
            self.mixer.add(Voice {
                samples: Arc::clone(self.catalog.clip(cue)),
                pos: 0,
                slot: Arc::clone(&self.voices[index]),
            });
        }

        /// Actualiza los objetivos del clima y arranca el único stream solo cuando hace falta.
        pub fn weather(&mut self, rain: f32, snow: f32, wind: f32, shelter: f32) {
            if self.weather.set_weather(rain, snow, wind, shelter) {
                self.ensure_weather_stream();
            }
        }

        /// Encola un trueno en el stream único de clima, despertándolo si estaba dormido.
        pub fn thunder(&mut self, seed: u32, gain: f32, pan: f32, distance: f32) {
            if self.weather.trigger_thunder(seed, gain, pan, distance) {
                self.ensure_weather_stream();
            }
        }

        fn ensure_weather_stream(&self) {
            if self.weather.try_claim_stream() {
                self.mixer.add(WeatherStream {
                    synth: WeatherSynth::new(Arc::clone(&self.weather)),
                    pending_right: None,
                });
            }
        }
    }

    /// Fuente estéreo intercalada bajo demanda para el clima y los truenos.
    struct WeatherStream {
        synth: WeatherSynth,
        pending_right: Option<f32>,
    }

    impl Iterator for WeatherStream {
        type Item = f32;

        fn next(&mut self) -> Option<Self::Item> {
            if let Some(right) = self.pending_right.take() {
                return Some(right);
            }
            let [left, right] = self.synth.next_frame()?;
            self.pending_right = Some(right);
            Some(left)
        }
    }

    impl Source for WeatherStream {
        fn current_span_len(&self) -> Option<usize> {
            None
        }

        fn channels(&self) -> ChannelCount {
            // Dos canales intercalados (izquierdo, derecho).
            NonZero::new(2).expect("dos canales no es cero")
        }

        fn sample_rate(&self) -> SampleRate {
            // WEATHER_SAMPLE_RATE es una constante no nula por construcción.
            NonZero::new(WEATHER_SAMPLE_RATE).expect("WEATHER_SAMPLE_RATE no es cero")
        }

        fn total_duration(&self) -> Option<Duration> {
            None
        }
    }

    /// Fuente corta sobre las muestras ya generadas; libera su cupo al descartarse.
    struct Voice {
        samples: Arc<[f32]>,
        pos: usize,
        slot: Arc<AtomicBool>,
    }

    impl Iterator for Voice {
        type Item = f32;

        fn next(&mut self) -> Option<Self::Item> {
            let sample = self.samples.get(self.pos).copied();
            if sample.is_some() {
                self.pos += 1;
            }
            sample
        }
    }

    impl Drop for Voice {
        fn drop(&mut self) {
            // Una sola liberación, tanto si terminó como si el stream la descartó antes.
            self.slot.store(false, Ordering::Release);
        }
    }

    impl Source for Voice {
        fn current_span_len(&self) -> Option<usize> {
            Some(self.samples.len().saturating_sub(self.pos))
        }

        fn channels(&self) -> ChannelCount {
            NonZero::<u16>::MIN
        }

        fn sample_rate(&self) -> SampleRate {
            // CLIP_RATE es una constante no nula por construcción.
            NonZero::new(CLIP_RATE).expect("CLIP_RATE no es cero")
        }

        fn total_duration(&self) -> Option<Duration> {
            Some(Duration::from_secs_f64(
                self.samples.len() as f64 / f64::from(CLIP_RATE),
            ))
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn la_voz_refleja_lo_que_queda_y_libera_el_cupo_al_descartarse() {
            let slot = Arc::new(AtomicBool::new(false));
            let take = |slot: &Arc<AtomicBool>| {
                (!slot.swap(true, Ordering::AcqRel)).then(|| Voice {
                    samples: Arc::from(vec![0.1_f32, 0.2]),
                    pos: 0,
                    slot: Arc::clone(slot),
                })
            };
            let first = take(&slot).expect("primer cupo libre");
            assert!(take(&slot).is_none(), "el cupo está ocupado");
            drop(first);
            let mut reused = take(&slot).expect("el cupo se reutiliza");

            assert_eq!(reused.current_span_len(), Some(2));
            assert_eq!(reused.next(), Some(0.1));
            assert_eq!(reused.current_span_len(), Some(1));
            assert_eq!(reused.next(), Some(0.2));
            assert_eq!(reused.current_span_len(), Some(0));
            assert_eq!(reused.next(), None);
            assert!(
                slot.load(Ordering::Acquire),
                "mientras la voz vive no se libera"
            );
            drop(reused);
            assert!(!slot.load(Ordering::Acquire), "se libera al descartarse");
        }
    }
}

// Sin backend en el resto de targets: compila y se juega en silencio.
#[cfg(not(any(
    windows,
    target_os = "macos",
    all(feature = "audio-linux", target_os = "linux")
)))]
mod backend {
    use super::Cue;

    /// Backend vacío: este target no reproduce audio.
    pub struct Backend;

    impl Backend {
        /// No hay dispositivo que abrir.
        pub fn open() -> Option<Self> {
            None
        }

        /// Sin salida, no hay nada que mezclar.
        pub fn play(&mut self, _cue: Cue) {}

        /// Sin salida, no hay clima que sintetizar.
        pub fn weather(&mut self, _rain: f32, _snow: f32, _wind: f32, _shelter: f32) {}

        /// Sin salida, no hay truenos que sintetizar.
        pub fn thunder(&mut self, _seed: u32, _gain: f32, _pan: f32, _distance: f32) {}
    }
}

#[cfg(test)]
mod tests {
    use super::bank::Catalog;
    use super::*;
    use crate::inventory::Item;

    #[test]
    fn el_registro_declara_recetas_unicas_y_deterministas() {
        let first = Catalog::generate();
        let second = Catalog::generate();
        for &cue in Cue::ALL {
            let samples = first.clip(cue);
            assert!(!samples.is_empty(), "{cue:?} no puede quedarse sin receta");
            assert_eq!(samples, second.clip(cue), "el efecto es determinista");
            assert!(samples
                .iter()
                .all(|sample| sample.is_finite() && (-1.0..=1.0).contains(sample)));
            assert!(
                samples.iter().any(|sample| sample.abs() > 0.01),
                "{cue:?} no puede ser silencio"
            );
        }
        assert_ne!(
            first.clip(Cue::BlockBreak),
            first.clip(Cue::BlockPlace),
            "romper y colocar deben sonar distinto"
        );
    }

    #[test]
    fn solo_las_acciones_aceptadas_tienen_efecto() {
        let clay = Item::Block(vx_core::CLAY);
        assert_eq!(
            cue_for(PendingOutcome::Granted(clay)),
            Some(Cue::BlockBreak)
        );
        assert_eq!(
            cue_for(PendingOutcome::Consumed(clay)),
            Some(Cue::BlockPlace)
        );
        assert_eq!(
            cue_for(PendingOutcome::GrantLost(clay)),
            Some(Cue::BlockBreak)
        );
        assert_eq!(
            cue_for(PendingOutcome::ConsumeLost(clay)),
            Some(Cue::BlockPlace)
        );
        assert_eq!(cue_for(PendingOutcome::Rejected(clay)), None);
        assert_eq!(cue_for(PendingOutcome::None), None);
    }
}
