use super::*;
use crate::MeshVertex;

/// Marca de posición fina F6 en el bit 15 de `pos.x`. Este módulo no la interpreta:
/// solo comprueba que el vértice iluminado la conserva.
const POSITION_FLAG: u16 = 0x8000;

fn light(sky: u8, block: u8, ao: u8, flags: u8) -> VertexLight {
    VertexLight::new(sky, block, ao, flags).expect("rangos válidos en el test")
}

#[test]
fn lit_vertex_has_twelve_bytes_and_explicit_offsets() {
    assert_eq!(LitVertex::SIZE, 12);
    assert_eq!(core::mem::size_of::<LitVertex>(), 12);
    assert_eq!(core::mem::align_of::<LitVertex>(), 2);
    assert_eq!(core::mem::offset_of!(LitVertex, mesh), 0);
    assert_eq!(core::mem::offset_of!(LitVertex, light), 8);
    assert_eq!(core::mem::offset_of!(LitVertex, pad), 10);

    let zero = LitVertex::default();
    assert_eq!(bytemuck::bytes_of(&zero).len(), 12);
    assert_eq!(zero.pad(), 0, "pad inicializado a cero");
}

#[test]
fn prefix_preserves_legacy_vertex_bytes() {
    let base = MeshVertex::new([1, 2, 3], 2, 5);
    let lit = LitVertex::new(base, VertexLight::DARK);
    assert_eq!(lit.pad(), 0);

    let bytes = bytemuck::bytes_of(&lit);
    assert_eq!(&bytes[..8], bytemuck::bytes_of(&base));
    // Pos (1,2,3), meta = 0x4005. Constantes para ambos endian nativos de repr(C).
    let expected = if cfg!(target_endian = "little") {
        [0x01, 0x00, 0x02, 0x00, 0x03, 0x00, 0x05, 0x40]
    } else {
        [0x00, 0x01, 0x00, 0x02, 0x00, 0x03, 0x40, 0x05]
    };
    assert_eq!(&bytes[..8], &expected);
    assert_eq!(&bytes[8..], &[0, 0, 0, 0], "luz nula y pad a cero");

    let back = lit.mesh();
    assert_eq!(back.pos, base.pos);
    assert_eq!(back.meta, base.meta);
}

#[test]
fn light_fields_use_their_assigned_bits() {
    let base = MeshVertex::new([0; 3], 0, 0);
    let lit = LitVertex::new(base, light(0xF, 0xA, 0b10, 0b101010));
    // Oráculo explícito: sky 0..3, block 4..7, AO 8..9 y flags 10..15.
    let expected: u16 = 0x000F | (0x000A << 4) | (0b10 << 8) | (0b101010 << 10);
    assert_eq!(lit.light_bits(), expected);
    assert_eq!(lit.light(), light(0xF, 0xA, 2, 42));

    let bytes = bytemuck::bytes_of(&lit);
    assert_eq!(&bytes[8..10], &expected.to_ne_bytes());

    assert_eq!(
        LitVertex::new(base, light(0xA, 0, 0, 0)).light_bits(),
        0x000A
    );
    assert_eq!(
        LitVertex::new(base, light(0, 0xA, 0, 0)).light_bits(),
        0x00A0
    );
    assert_eq!(LitVertex::new(base, light(0, 0, 3, 0)).light_bits(), 0x0300);
    assert_eq!(
        LitVertex::new(base, light(0, 0, 0, 63)).light_bits(),
        63 << 10
    );
}

#[test]
fn out_of_range_vertex_light_fields_are_rejected() {
    assert_eq!(
        VertexLight::new(16, 0, 0, 0),
        Err(VertexLightError::Sky(16))
    );
    assert_eq!(
        VertexLight::new(0, 16, 0, 0),
        Err(VertexLightError::Block(16))
    );
    assert_eq!(VertexLight::new(0, 0, 4, 0), Err(VertexLightError::Ao(4)));
    assert_eq!(
        VertexLight::new(0, 0, 0, 64),
        Err(VertexLightError::Flags(64))
    );
    assert!(VertexLight::new(15, 15, 3, 63).is_ok());
}

#[test]
fn all_light_bit_patterns_roundtrip() {
    for bits in 0..=u16::MAX {
        let decoded = VertexLight::unpack(bits);
        assert!(decoded.sky() <= 15);
        assert!(decoded.block() <= 15);
        assert!(decoded.ao() <= 3);
        assert!(decoded.flags() <= 63);
        assert_eq!(decoded.pack(), bits, "bits={bits:#06x}");
    }
}

#[test]
fn preserves_legacy_fine_and_foliage_vertices_at_layer_limits() {
    // Ruta legacy: posiciones 0..=32, las 8 normales y capas mínima/máxima.
    for normal in 0..8u8 {
        for layer in [0u16, 1, 8191] {
            let base = MeshVertex::new([0, 32, 32], normal, layer);
            let lit = LitVertex::new(base, light(15, 0, 3, 0));
            assert_eq!(
                &bytemuck::bytes_of(&lit)[..8],
                bytemuck::bytes_of(&base),
                "normal {normal} capa {layer}"
            );
            assert_eq!(lit.mesh().meta, base.meta);
        }
    }

    // Ruta fina F6: bit 15 de pos.x y coordenadas en octavos hasta 256. No se enmascara
    // la marca ni se multiplica la escala: el prefijo debe ser idéntico.
    for coordinate in [0u16, 1, 8, 256] {
        let positions = [POSITION_FLAG | coordinate, 256, 128];
        let base = MeshVertex {
            pos: positions,
            meta: 0x4005,
        };
        let lit = LitVertex::new(base, light(0, 15, 0, 63));
        let back = lit.mesh();
        assert_eq!(back.pos, positions);
        assert_eq!(back.pos[0] & POSITION_FLAG, POSITION_FLAG);
        assert_eq!(back.pos[0] & !POSITION_FLAG, coordinate);
        assert_eq!(&bytemuck::bytes_of(&lit)[..8], bytemuck::bytes_of(&base));
    }

    // Follaje: normales 6 y 7 con la capa extrema; meta no cambia.
    for normal in [6u8, 7] {
        let base = MeshVertex::new([31, 0, 17], normal, 8191);
        let lit = LitVertex::new(base, light(3, 12, 1, 0));
        let back = lit.mesh();
        assert_eq!(back.pos, [31, 0, 17]);
        assert_eq!(back.meta & 0x1FFF, 8191);
        assert_eq!(back.meta >> 13, u16::from(normal));
        assert_eq!(&bytemuck::bytes_of(&lit)[..8], bytemuck::bytes_of(&base));
    }
}
