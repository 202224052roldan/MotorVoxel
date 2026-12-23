//! Escritura de archivos de texto con publicación atómica en su mismo directorio.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

const TEMP_ATTEMPTS: u64 = 128;
static NEXT_TEMP_ID: AtomicU64 = AtomicU64::new(0);

/// Escribe `bytes` en un temporal y lo publica reemplazando `path` al final.
pub fn write(path: &Path, bytes: &[u8]) -> io::Result<()> {
    write_with(path, bytes, || Ok(()))
}

/// Variante con un punto de corte antes del reemplazo, usada para probar la garantía.
fn write_with(
    path: &Path,
    bytes: &[u8],
    before_rename: impl FnOnce() -> io::Result<()>,
) -> io::Result<()> {
    let (temporary, mut file) = create_temporary(path)?;
    let result = file.write_all(bytes).and_then(|()| file.sync_all());
    drop(file);
    let result = result
        .and_then(|()| before_rename())
        .and_then(|()| fs::rename(&temporary, path))
        .and_then(|()| sync_parent(path));
    if result.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    result
}

fn create_temporary(path: &Path) -> io::Result<(PathBuf, File)> {
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let file_name = path
        .file_name()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "ruta sin nombre de archivo"))?
        .to_string_lossy();

    // El nombre fijo facilita inspeccionar un temporal dejado por una interrupción. Si sigue
    // ocupado, se prueba otro nombre para que una escritura posterior no quede bloqueada.
    let fixed = parent.join(format!(".{file_name}.tmp"));
    match open_new(&fixed) {
        Ok(file) => return Ok((fixed, file)),
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
        Err(error) => return Err(error),
    }

    for _ in 0..TEMP_ATTEMPTS {
        let id = NEXT_TEMP_ID.fetch_add(1, Ordering::Relaxed);
        let candidate = parent.join(format!(".{file_name}.{}.{}.tmp", std::process::id(), id));
        match open_new(&candidate) {
            Ok(file) => return Ok((candidate, file)),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "no hay un nombre temporal disponible",
    ))
}

fn open_new(path: &Path) -> io::Result<File> {
    OpenOptions::new().write(true).create_new(true).open(path)
}

fn sync_parent(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        let parent = path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        match File::open(parent).and_then(|directory| directory.sync_all()) {
            Ok(()) => {}
            // Hay sistemas de archivos Unix que no permiten fsync de directorios.
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::Unsupported | io::ErrorKind::InvalidInput
                ) => {}
            Err(error) => return Err(error),
        }
    }
    let _ = path;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_root(tag: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("vx-game-atomic-write-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("carpeta temporal");
        dir
    }

    #[test]
    fn un_fallo_antes_del_reemplazo_conserva_el_destino_valido() {
        let root = temp_root("corte");
        let path = root.join("mundo.txt");
        fs::write(&path, b"contenido anterior").expect("destino inicial");

        let error = write_with(&path, b"contenido nuevo", || {
            Err(io::Error::other("corte simulado"))
        })
        .expect_err("el punto de corte debe fallar");

        assert_eq!(error.kind(), io::ErrorKind::Other);
        assert_eq!(
            fs::read(&path).expect("destino conservado"),
            b"contenido anterior"
        );
        let leftovers = fs::read_dir(&root).expect("carpeta temporal").count();
        assert_eq!(
            leftovers, 1,
            "el temporal de la escritura fallida se limpia"
        );
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn un_temporal_sobrante_no_bloquea_dos_escrituras() {
        let root = temp_root("reintento");
        let path = root.join("ajustes.txt");
        fs::write(&path, b"contenido anterior").expect("destino inicial");
        fs::write(root.join(".ajustes.txt.tmp"), b"temporal interrumpido")
            .expect("temporal sobrante");

        write(&path, b"primera escritura").expect("primer reemplazo");
        write(&path, b"segunda escritura").expect("segundo reemplazo");
        assert_eq!(
            fs::read(&path).expect("contenido final"),
            b"segunda escritura"
        );
        let _ = fs::remove_dir_all(root);
    }
}
