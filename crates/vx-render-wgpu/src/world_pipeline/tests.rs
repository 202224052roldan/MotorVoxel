//! Pruebas del layout del vértice y de la composición del pipeline (sin GPU).
//!
//! F4-P5 conserva 8 B y atributos en 0/4/6; los 13 bits bajos llevan la capa.
//! El golden binario permanece idéntico al de P4.

use super::*;

#[test]
fn el_vertice_sigue_midiendo_ocho_bytes_y_el_layout_no_cambia() {
    // Contrato vigente (spec §1.2 y §8.4).
    assert_eq!(MeshVertex::SIZE, 8);
    assert_eq!(core::mem::size_of::<MeshVertex>(), 8);

    let layout = vertex_layout();
    assert_eq!(layout.array_stride, MeshVertex::SIZE as u64);
    assert_eq!(layout.step_mode, VertexStepMode::Vertex);
    assert_eq!(layout.attributes.len(), 3);

    assert_eq!(layout.attributes[0].offset, 0);
    assert_eq!(layout.attributes[0].shader_location, 0);
    assert_eq!(layout.attributes[0].format, VertexFormat::Uint16x2);

    assert_eq!(layout.attributes[1].offset, 4);
    assert_eq!(layout.attributes[1].shader_location, 1);
    assert_eq!(layout.attributes[1].format, VertexFormat::Uint16);

    assert_eq!(layout.attributes[2].offset, 6);
    assert_eq!(layout.attributes[2].shader_location, 2);
    assert_eq!(layout.attributes[2].format, VertexFormat::Uint16);

    // Número de atributos exacto: la textura no añade ni quita atributos al vértice.
    assert_eq!(layout.attributes.len(), 3);
}

#[test]
fn el_meta_del_vertice_conserva_el_golden_con_normal_mas_capa() {
    // Golden de la spec §8.4: meta = (normal << 13) | layer, en little endian.
    let vertex = MeshVertex::new([1, 2, 3], 2, 5);
    let bytes = bytemuck::bytes_of(&vertex);
    assert_eq!(bytes, &[0x01, 0x00, 0x02, 0x00, 0x03, 0x00, 0x05, 0x40]);
    assert_eq!(vertex.meta, 0x4005);
    assert_eq!(u32::from(vertex.meta & 0x1FFF), 5, "13 bits bajos = capa");
    assert_eq!(vertex.meta >> 13, 2, "3 bits altos = normal");
}
