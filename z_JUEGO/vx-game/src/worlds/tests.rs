//! Tests de la carpeta de mundos: saneado, metadatos, semillas, lista, creación y borrado.
//!
//! Todos usan una carpeta temporal dentro de `TMP` y se limpian al empezar, así que no
//! escriben en el repositorio ni dependen del directorio de trabajo. Sin GPU y sin ventana.

use super::*;

/// Carpeta temporal propia de cada test (el nombre lleva el del test para que puedan correr
/// en paralelo).
fn temp_root(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("vx-game-mundos-{}-{tag}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("carpeta temporal");
    dir
}

/// Escribe un mundo de prueba en `root/<carpeta>/mundo.txt`.
fn write_world(root: &Path, folder: &str, meta: &WorldMeta) {
    let dir = root.join(folder);
    std::fs::create_dir_all(&dir).expect("carpeta del mundo");
    std::fs::write(dir.join(META_NAME), meta.to_text()).expect("mundo.txt");
}

#[test]
fn el_nombre_de_carpeta_se_sanea() {
    // Solo minúsculas ASCII, números y guiones: ni puntos, ni barras, ni tildes.
    assert_eq!(folder_name("Mi mundo"), "mi-mundo");
    assert_eq!(folder_name("  Aldea  "), "aldea");
    assert_eq!(folder_name("a/b\\c"), "abc");
    assert_eq!(folder_name("Cañón_del_Río"), "canon-del-rio");
    assert_eq!(folder_name("Ñandú Nº 1"), "nandu-n-1");
    assert_eq!(folder_name("¡Hola!"), "hola");
    // Un nombre que no deja nada (o que solo trae puntos) cae al nombre de serie.
    assert_eq!(folder_name(".."), "mundo");
    assert_eq!(folder_name("---"), "mundo");
    assert_eq!(folder_name(""), "mundo");
    // Los dispositivos reservados de Windows no se pueden crear como carpeta.
    assert_eq!(folder_name("CON"), "con-mundo");
    assert_eq!(folder_name("nul"), "nul-mundo");
}

#[test]
fn los_nombres_repetidos_llevan_sufijo() {
    assert_eq!(unique_folder("aldea", |_| false), "aldea");
    let taken = ["aldea", "aldea-2", "aldea-3"];
    assert_eq!(
        unique_folder("aldea", |name| taken.contains(&name)),
        "aldea-4"
    );
    // El sufijo empieza en -2: -1 no se usa.
    let taken = ["aldea"];
    assert_eq!(
        unique_folder("aldea", |name| taken.contains(&name)),
        "aldea-2"
    );
}

#[test]
fn el_nombre_visible_se_limpia_sin_perder_el_texto() {
    assert_eq!(clean_name("  Mi   mundo  "), "Mi mundo");
    assert_eq!(clean_name("Aldea\tdel\trío"), "Aldea del río");
    // El almohadilla empezaría un comentario en el archivo: se convierte en espacio.
    assert_eq!(clean_name("a#b"), "a b");
    let largo = "x".repeat(NAME_MAX + 20);
    assert_eq!(clean_name(&largo).chars().count(), NAME_MAX);
}

#[test]
fn mundo_txt_ida_y_vuelta() {
    let meta = WorldMeta::new("Aldea del río", 1_234, WorldType::Classic, true);
    let text = meta.to_text();
    assert!(text.contains("nombre = Aldea del río"));
    assert!(text.contains("semilla = 1234"));
    assert!(text.contains("tipo = clasico"));
    assert!(text.contains("rios = si"));
    let back = WorldMeta::parse(&text).expect("se relee");
    assert_eq!(back, meta);
    assert_eq!(back.created, meta.created, "la fecha viaja con el archivo");
}

#[test]
fn mundo_txt_ignora_claves_raras_y_comentarios() {
    let meta = WorldMeta::new("Playa", 7, WorldType::Landscape, false);
    let raro = format!(
        "# cabecera\n\
         color = azul\n\
         linea sin igual\n\
         desconocida = 12\n\
         {}\n\
         otra = más\n",
        meta.to_text()
    );
    let back = WorldMeta::parse(&raro).expect("las claves raras no invalidan el mundo");
    assert_eq!(back, meta);
}

#[test]
fn mundo_txt_sin_los_campos_obligatorios_no_vale() {
    assert!(WorldMeta::parse("").is_err());
    assert!(WorldMeta::parse("nombre = Solo el nombre").is_err());
    assert!(WorldMeta::parse("nombre = X\nsemilla = 3\ntipo = desierto").is_err());
    assert!(WorldMeta::parse("nombre = X\nsemilla = ninguno\ntipo = paisaje").is_err());
    // La fecha, el formato y los ríos no son obligatorios: se conservan los valores de serie.
    let meta = WorldMeta::parse("formato = 3\nnombre = X\nsemilla = 5\ntipo = paisaje").unwrap();
    assert_eq!(meta.format, 3);
    assert_eq!(meta.created, None);
    assert_eq!(meta.kind, WorldType::Landscape);
    assert!(!meta.rivers);
}

#[test]
fn las_claves_historicas_ausentes_conservan_sus_valores_de_serie() {
    let meta =
        WorldMeta::parse("nombre = X\nsemilla = 5\ntipo = paisaje").expect("mundo histórico");
    assert_eq!(meta.format, FORMAT_VERSION);
    assert!(!meta.rivers);
    assert_eq!(meta.created, None);
}

#[test]
fn los_valores_explicitos_ilegibles_dan_un_error_entendible() {
    let format = WorldMeta::parse("formato = basura\nnombre = X\nsemilla = 5\ntipo = paisaje")
        .expect_err("formato ilegible");
    assert!(format.contains("formato inválido"), "{format}");

    let rivers = WorldMeta::parse("nombre = X\nsemilla = 5\ntipo = paisaje\nrios = basura")
        .expect_err("ríos ilegibles");
    assert!(rivers.contains("rios debe ser si o no"), "{rivers}");
}

#[test]
fn una_ruta_directa_usa_mundo_txt_y_sin_el_archivo_conserva_compatibilidad() {
    let root = temp_root("rios-directo");
    let dir = root.join("partida");
    std::fs::create_dir_all(&dir).expect("carpeta");
    std::fs::write(
        dir.join(META_NAME),
        "nombre = X\nsemilla = 5\ntipo = paisaje\nrios = no\n",
    )
    .expect("metadatos");
    validate_save_dir_meta(&dir).expect("metadatos válidos");

    std::fs::remove_file(dir.join(META_NAME)).expect("quitar metadatos");
    validate_save_dir_meta(&dir).expect("compatibilidad histórica");
}

#[test]
fn el_tipo_se_interpreta_en_las_dos_formas() {
    assert_eq!(WorldType::parse("paisaje"), Some(WorldType::Landscape));
    assert_eq!(WorldType::parse("clasico"), Some(WorldType::Classic));
    assert_eq!(WorldType::parse("clásico"), Some(WorldType::Classic));
    assert_eq!(WorldType::parse("VerticalBiomes"), Some(WorldType::Classic));
    assert_eq!(WorldType::parse("desierto"), None);
    assert_eq!(WorldType::Classic.next(1), WorldType::Landscape);
    assert_eq!(WorldType::Landscape.next(-1), WorldType::Classic);
}

#[test]
fn la_semilla_de_texto_es_determinista_y_estable() {
    // Un número se respeta tal cual (con espacios alrededor).
    assert_eq!(seed_from_text("123"), 123);
    assert_eq!(seed_from_text(" 123 "), 123);
    assert_eq!(seed_from_text("0"), 0);
    // El texto no numérico se deriva con FNV-1a + fmix32: valores congelados a propósito,
    // para que un cambio de algoritmo rompa este test y no las partidas de los jugadores.
    assert_eq!(seed_from_text("voxelcraft"), 2_737_774_640);
    assert_eq!(seed_from_text("voxelcraft"), seed_from_text("voxelcraft"));
    assert_ne!(seed_from_text("voxelcraft"), seed_from_text("voxelcrafT"));
    assert_ne!(seed_from_text("á"), seed_from_text("a"));
    // Un entero fuera del rango de 32 bits no se trunca: se hashea como texto.
    let grande = seed_from_text("4294967296");
    assert_ne!(grande, 0);
    assert_eq!(grande, seed_from_text("4294967296"));
}

#[test]
fn la_fecha_de_creacion_es_utc_sin_dependencias() {
    assert_eq!(timestamp_utc(0), "1970-01-01 00:00");
    assert_eq!(timestamp_utc(86_400 + 61), "1970-01-02 00:01");
    assert_eq!(timestamp_utc(1_700_000_000), "2023-11-14 22:13");
    // Un instante anterior a la época no desborda ni miente con la fecha.
    assert_eq!(timestamp_utc(-86_400), "1969-12-31 00:00");
    let meta = WorldMeta::new("Hoy", 1, WorldType::Landscape, false);
    let created = meta.created.expect("los mundos nuevos llevan fecha");
    assert_eq!(created.len(), 16, "{created}");
    assert_eq!(&created[4..5], "-");
    assert_eq!(&created[13..14], ":");
}

#[test]
fn la_lista_es_ordenada_y_tolera_carpetas_rotas() {
    let root = temp_root("lista");
    write_world(
        &root,
        "zeta",
        &WorldMeta::new("Zeta", 1, WorldType::Landscape, false),
    );
    write_world(
        &root,
        "alfa",
        &WorldMeta::new("alfa", 2, WorldType::Classic, true),
    );
    // Sin mundo.txt, con el archivo corrupto y un archivo suelto: se ignoran.
    std::fs::create_dir_all(root.join("vacia")).unwrap();
    std::fs::create_dir_all(root.join("rota")).unwrap();
    std::fs::write(root.join("rota").join(META_NAME), "no es un mundo\n").unwrap();
    std::fs::write(root.join("suelto.txt"), "x").unwrap();

    let entries = scan(&root);
    let names: Vec<&str> = entries
        .iter()
        .map(|entry| entry.meta.name.as_str())
        .collect();
    assert_eq!(names, ["alfa", "Zeta"], "orden estable por nombre");
    assert_eq!(entries[0].folder, "alfa");
    assert_eq!(entries[1].folder, "zeta");
    assert_eq!(entries[0].summary(), "alfa · Clásico · con ríos");
    assert_eq!(entries[1].summary(), "Zeta · Paisaje · sin ríos");

    // Una raíz que no existe todavía no es un error: es una lista vacía.
    assert!(scan(&root.join("no-existe")).is_empty());
}

#[test]
fn crear_escribe_la_carpeta_y_los_metadatos() {
    let root = temp_root("crear");
    let meta = WorldMeta::new("Mi mundo", 77, WorldType::Classic, false);
    let dir = create(&root, &meta).expect("se crea");
    assert_eq!(
        dir.file_name().and_then(|name| name.to_str()),
        Some("mi-mundo")
    );
    let read = read_meta(&dir).expect("metadatos legibles");
    assert_eq!(read, meta);
    assert!(dir.join(META_NAME).is_file());
    // El segundo mundo con el mismo nombre no pisa al primero.
    let second = create(&root, &meta).expect("se crea el segundo");
    assert_eq!(
        second.file_name().and_then(|name| name.to_str()),
        Some("mi-mundo-2")
    );
    assert_eq!(scan(&root).len(), 2);
    assert_eq!(read_meta(&second).unwrap().name, "Mi mundo");
}

#[test]
fn crear_no_acepta_nombres_que_se_escapen_de_mundos() {
    let root = temp_root("crear-raro");
    // El nombre visible trae separadores y puntos: la carpeta sigue siendo una sola hija.
    let meta = WorldMeta::new("../../fuera", 1, WorldType::Landscape, false);
    let dir = create(&root, &meta).expect("se crea con nombre saneado");
    assert_eq!(dir.parent(), Some(root.as_path()));
    assert_eq!(
        dir.file_name().and_then(|name| name.to_str()),
        Some("fuera")
    );
}

#[test]
fn borrar_solo_dentro_de_mundos() {
    let base = temp_root("borrar");
    let root = base.join(DIR_NAME);
    std::fs::create_dir_all(&root).unwrap();
    write_world(
        &root,
        "aldea",
        &WorldMeta::new("Aldea", 1, WorldType::Landscape, false),
    );
    let fuera = base.join("fuera");
    std::fs::create_dir_all(&fuera).unwrap();
    std::fs::write(fuera.join("importante.txt"), "no borrar").unwrap();

    // Rutas con '..', separadores o la propia raíz: se rechazan y no tocan nada.
    assert!(delete(&root, "../fuera").is_err());
    assert!(delete(&root, "aldea/../../fuera").is_err());
    assert!(delete(&root, "..").is_err());
    assert!(delete(&root, ".").is_err());
    assert!(delete(&root, "").is_err());
    assert!(
        fuera.join("importante.txt").is_file(),
        "lo de fuera sigue ahí"
    );
    assert!(root.is_dir());

    // La carpeta de un mundo sí se borra, con su contenido.
    std::fs::write(root.join("aldea").join("partida.bin"), b"datos").unwrap();
    delete(&root, "aldea").expect("se borra el mundo");
    assert!(!root.join("aldea").exists());
    assert!(scan(&root).is_empty());
}

#[test]
fn borrar_rechaza_un_enlace_que_sale_de_mundos() {
    // En Windows crear enlaces requiere privilegios, así que el test se salta si no se
    // puede: lo que se comprueba es que la ruta canónica mande, no el nombre.
    let base = temp_root("enlace");
    let root = base.join(DIR_NAME);
    std::fs::create_dir_all(&root).unwrap();
    let fuera = base.join("fuera");
    std::fs::create_dir_all(&fuera).unwrap();
    #[cfg(unix)]
    let linked = std::os::unix::fs::symlink(&fuera, root.join("atajo")).is_ok();
    #[cfg(windows)]
    let linked = std::os::windows::fs::symlink_dir(&fuera, root.join("atajo")).is_ok();
    #[cfg(not(any(unix, windows)))]
    let linked = false;
    if !linked {
        return;
    }
    assert!(delete(&root, "atajo").is_err(), "un atajo no es un mundo");
    assert!(fuera.is_dir(), "el destino del atajo sigue ahí");
}

#[test]
fn entrar_lleva_el_tipo_los_rios_y_la_marca_del_menu() {
    let root = Path::new(DIR_NAME);
    for kind in WorldType::ALL {
        for rivers in [false, true] {
            let meta = WorldMeta {
                name: String::from("Mundo"),
                seed: 42,
                kind,
                rivers,
                mode: WorldMode::Classic,
                format: FORMAT_VERSION,
                created: None,
            };
            let entry = Entry {
                folder: String::from("mundo"),
                meta,
                compat: Compat::Ok,
            };
            let mut expected = vec![
                String::from("--save-dir"),
                root.join("mundo").to_string_lossy().into_owned(),
                String::from("--seed"),
                String::from("42"),
                String::from("--water"),
            ];
            if kind == WorldType::Classic {
                expected.push(String::from("--vertical-classic"));
            }
            expected.push(String::from(if rivers {
                "--rivers"
            } else {
                "--no-rivers"
            }));
            expected.push(String::from("--from-menu"));
            assert_eq!(enter_argv(root, &entry), expected, "{kind:?} ríos={rivers}");
        }
    }
}

fn meta_of(kind: WorldType, rivers: bool) -> WorldMeta {
    WorldMeta {
        name: String::from("Antiguo"),
        seed: 77,
        kind,
        rivers,
        mode: WorldMode::Classic,
        format: FORMAT_VERSION,
        created: None,
    }
}

#[test]
fn un_mundo_sin_partida_o_con_la_version_actual_se_puede_abrir() {
    let root = temp_root("compat-ok");
    for (index, (kind, rivers)) in [
        (WorldType::Landscape, false),
        (WorldType::Classic, false),
        (WorldType::Landscape, true),
        (WorldType::Classic, true),
    ]
    .into_iter()
    .enumerate()
    {
        let meta = meta_of(kind, rivers);
        let dir = root.join(format!("m{index}"));
        std::fs::create_dir_all(&dir).expect("carpeta");
        assert_eq!(check_compat(&dir, &meta), Compat::Ok, "sin partida");
        write_test_save(&dir, &meta, expected_key(&meta).gen_version());
        assert_eq!(
            check_compat(&dir, &meta),
            Compat::Ok,
            "{kind:?} ríos={rivers}"
        );
    }
}

#[test]
fn un_guardado_de_otra_gen_version_es_version_antigua_o_nueva() {
    let root = temp_root("compat-version");
    let meta = meta_of(WorldType::Landscape, false);
    let current = expected_key(&meta).gen_version();
    let old = root.join("viejo");
    write_test_save(&old, &meta, current - 1);
    assert_eq!(
        check_compat(&old, &meta),
        Compat::OldVersion {
            saved: current - 1,
            current
        }
    );
    let new = root.join("nuevo");
    write_test_save(&new, &meta, current + 1);
    assert_eq!(
        check_compat(&new, &meta),
        Compat::NewerVersion {
            saved: current + 1,
            current
        }
    );
    // Con ríos pasa lo mismo dentro del espacio de versiones hidrológicas.
    let rivers = meta_of(WorldType::Classic, true);
    let current = expected_key(&rivers).gen_version();
    let dir = root.join("rios");
    write_test_save(&dir, &rivers, current - 1);
    assert!(matches!(
        check_compat(&dir, &rivers),
        Compat::OldVersion { .. }
    ));
}

/// Los guardados del terreno v1 (antes del relieve v2, G1 de ADR-011) llevaban estas claves
/// exactas: sin ríos 3 (Clásico) y 5 (Paisaje); con ríos `0x0400 + id` y `0x0600 + id`. Todas
/// deben salir como «versión antigua», no como «no coincide».
#[test]
fn los_guardados_del_terreno_v1_son_version_antigua() {
    use vx_core::world::GEN_VERSION_HYDRO_MIN;
    let root = temp_root("compat-v1");
    // (tipo, ríos, versión que guardaba el terreno v1 o G1)
    for (index, (kind, rivers, old)) in [
        (WorldType::Classic, false, 3),
        (WorldType::Landscape, false, 5),
        (WorldType::Classic, true, 0x0400),
        (WorldType::Landscape, true, 0x0600),
        // La versión 4 de Paisaje con ríos (`0x0500 + id`) también es antigua.
        (WorldType::Landscape, true, 0x0500),
        // Las versiones G1 (antes de G2) también son antiguas.
        (WorldType::Classic, false, 7),
        (WorldType::Landscape, false, 8),
        (WorldType::Classic, true, 0x0700),
        (WorldType::Landscape, true, 0x0800),
    ]
    .into_iter()
    .enumerate()
    {
        let meta = meta_of(kind, rivers);
        let current = expected_key(&meta).gen_version();
        // Con ríos, la versión guardada lleva la misma identidad de red sobre la base antigua.
        let saved = if rivers {
            old + (current - expected_hydro_base(kind))
        } else {
            old
        };
        assert!(saved < current, "{kind:?} ríos={rivers}");
        assert_eq!(
            rivers,
            saved >= GEN_VERSION_HYDRO_MIN,
            "{kind:?} ríos={rivers}"
        );
        let dir = root.join(format!("v1-{index}"));
        write_test_save(&dir, &meta, saved);
        assert_eq!(
            check_compat(&dir, &meta),
            Compat::OldVersion { saved, current },
            "{kind:?} ríos={rivers} guardado {saved:#06x}"
        );
    }
}

/// Base hidrológica del terreno actual de cada tipo, para reconstruir claves antiguas.
fn expected_hydro_base(kind: WorldType) -> u16 {
    match kind {
        WorldType::Landscape => vx_core::world::GEN_VERSION_SCENIC_HYDRO_BASE,
        _ => vx_core::world::GEN_VERSION_HYDRO_BASE,
    }
}
#[test]
fn un_guardado_con_otra_semilla_o_sin_los_rios_no_coincide() {
    let root = temp_root("compat-otro");
    let meta = meta_of(WorldType::Landscape, false);
    // Misma carpeta, pero mundo.txt dice otra semilla.
    let dir = root.join("semilla");
    write_test_save(&dir, &meta, expected_key(&meta).gen_version());
    let other_seed = WorldMeta {
        seed: 78,
        ..meta.clone()
    };
    assert_eq!(check_compat(&dir, &other_seed), Compat::OtherWorld);
    // Guardado con ríos y mundo.txt sin ríos.
    let with_rivers = WorldMeta {
        rivers: true,
        ..meta.clone()
    };
    let dir = root.join("rios");
    write_test_save(&dir, &with_rivers, expected_key(&with_rivers).gen_version());
    assert_eq!(check_compat(&dir, &meta), Compat::OtherWorld);
}

#[test]
fn un_manifiesto_ilegible_o_un_formato_nuevo_no_rompen_la_lista() {
    let root = temp_root("compat-roto");
    let meta = meta_of(WorldType::Landscape, false);
    let dir = root.join("roto");
    std::fs::create_dir_all(&dir).expect("carpeta");
    std::fs::write(dir.join("world.vxed"), b"basura que no es un manifiesto").expect("manifiesto");
    assert!(matches!(check_compat(&dir, &meta), Compat::Damaged(_)));
    let newer = WorldMeta {
        format: FORMAT_VERSION + 1,
        ..meta
    };
    assert_eq!(
        check_compat(&dir, &newer),
        Compat::NewerFormat(FORMAT_VERSION + 1)
    );
}

#[test]
fn el_mensaje_explica_la_causa_y_nombra_el_mundo() {
    assert_eq!(Compat::Ok.message("Aldea"), None);
    assert_eq!(Compat::Ok.list_tag(), None);
    let old = Compat::OldVersion {
        saved: 4,
        current: 5,
    };
    let message = old.message("Aldea").expect("mensaje");
    assert!(
        message.starts_with("No se puede abrir «Aldea»"),
        "{message}"
    );
    assert!(
        message.contains("versión antigua del generador"),
        "{message}"
    );
    assert!(
        message.contains("v4") && message.contains("v5"),
        "{message}"
    );
    assert_eq!(old.list_tag(), Some("versión antigua"));
    let damaged = Compat::Damaged(String::from("checksum")).message("Aldea");
    assert!(damaged.expect("mensaje").contains("dañado"));
}

#[test]
fn la_lista_marca_los_mundos_de_version_antigua_sin_perder_los_demas() {
    let root = temp_root("compat-lista");
    let good = meta_of(WorldType::Landscape, false);
    let bad = WorldMeta {
        name: String::from("Zeta"),
        ..meta_of(WorldType::Classic, false)
    };
    write_world(&root, "bueno", &good);
    write_world(&root, "zeta", &bad);
    write_test_save(
        &root.join("zeta"),
        &bad,
        expected_key(&bad).gen_version() - 1,
    );
    // Un mundo con el manifiesto roto tampoco impide leer la lista.
    let broken = WorldMeta {
        name: String::from("Medio"),
        ..good.clone()
    };
    write_world(&root, "medio", &broken);
    std::fs::write(root.join("medio").join("world.vxed"), b"xx").expect("manifiesto");
    let entries = scan(&root);
    assert_eq!(entries.len(), 3);
    assert_eq!(entries[0].meta.name, "Antiguo");
    assert!(entries[0].compat.is_ok());
    assert!(matches!(entries[1].compat, Compat::Damaged(_)));
    assert!(matches!(entries[2].compat, Compat::OldVersion { .. }));
}

#[test]
fn abrir_la_partida_con_otra_version_se_explica_igual_que_la_lista() {
    let root = temp_root("compat-abrir");
    let meta = meta_of(WorldType::Landscape, false);
    let current = expected_key(&meta).gen_version();
    let dir = root.join("viejo");
    write_test_save(&dir, &meta, current - 1);
    let error = vx_core::save::store::RegionStore::open(&dir, expected_key(&meta))
        .err()
        .expect("otra versión no abre");
    assert_eq!(
        compat_from_open_error(&error),
        Compat::OldVersion {
            saved: current - 1,
            current
        }
    );
    let other = StoreError::Invalid("manifiesto corrupto");
    assert!(matches!(compat_from_open_error(&other), Compat::Damaged(_)));
}

#[test]
fn leer_la_clave_no_toca_la_carpeta() {
    let root = temp_root("compat-solo-lectura");
    let dir = root.join("nuevo");
    assert_eq!(read_world_key(&dir).expect("sin carpeta"), None);
    assert!(!dir.exists(), "no se crea la carpeta al mirarla");
    let meta = meta_of(WorldType::Classic, false);
    write_test_save(&dir, &meta, expected_key(&meta).gen_version());
    assert_eq!(
        read_world_key(&dir).expect("manifiesto"),
        Some(expected_key(&meta))
    );
}

#[test]
fn ningun_mensaje_lleva_espacios_dobles() {
    let all = [
        Compat::OldVersion {
            saved: 4,
            current: 5,
        },
        Compat::NewerVersion {
            saved: 6,
            current: 5,
        },
        Compat::OtherWorld,
        Compat::NewerFormat(2),
        Compat::Damaged(String::from("checksum")),
    ];
    for compat in all {
        let message = compat.message("Aldea").expect("mensaje");
        assert!(!message.contains("  "), "{message}");
    }
}
