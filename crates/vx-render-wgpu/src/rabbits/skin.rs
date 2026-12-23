//! Atlas propio del conejo. Cada cara toma un recuadro de 8×8 del pelaje de 32×32.
use vx_core::tex::mips::{TileMips, BASE_BYTES};

// De la sombra al pelo claro, babero, punta, interior de oreja y nariz.
const PALETTES: [[u32; 8]; 3] = [
    [
        0x844029, 0xad592d, 0xc87a39, 0xe39951, 0xf1cd95, 0xffe8bc, 0xe89781, 0xc87565,
    ],
    [
        0x404352, 0x5b6170, 0x777f8c, 0x969faa, 0xc2c7cb, 0xebeae3, 0xd18e90, 0xad686e,
    ],
    [
        0x975230, 0xc48956, 0xe4cdab, 0xf3e0bf, 0xf6e6ce, 0xfff3da, 0xe19e87, 0xc87e6b,
    ],
];

pub(super) const LAYERS: u32 = PALETTES.len() as u32;

// Los ojos continúan por los laterales. El blanco marca el reflejo de la pupila.
const FACE: [&[u8; 8]; 8] = [
    b"23355332",
    b"22244222",
    b"11233211",
    b"KX2222XK",
    b"KK2222KK",
    b"23455432",
    b"44455444",
    b"55555555",
];
const SIDE: [&[u8; 8]; 8] = [
    b"23222332",
    b"21222232",
    b"11232222",
    b"K1322112",
    b"K2222232",
    b"33243222",
    b"44444223",
    b"55554444",
];
const CHEST: [&[u8; 8]; 8] = [
    b"24455442",
    b"34555543",
    b"44555544",
    b"55555555",
    b"45555554",
    b"34555543",
    b"23455432",
    b"12344321",
];

fn pixel(tile: usize, x: usize, y: usize, layer: usize) -> u32 {
    let coat = PALETTES[layer];
    let edge = x.min(7 - x);
    // El dibujo se fija por texel y se comparte incluso al instanciar otros ejemplares.
    let patch = (x / 2 * 7 + y / 2 * 3 + tile * 11 + (x + y * 3) / 4) % 9;
    let spotted = layer == 2;
    let fur = match patch {
        0 | 1 if spotted => 1,
        0 => 1,
        3 | 4 | 7 => 3,
        _ => 2,
    };
    let index = match tile {
        0 | 1 | 4 => {
            let pattern = match tile {
                0 => FACE,
                1 => SIDE,
                _ => CHEST,
            };
            match pattern[y][x] {
                b'K' => return if y == 3 { 0x19151b } else { 0x322326 },
                b'X' => return 0xfffdf4,
                b'2' if spotted && tile == 0 && edge >= 2 => 5,
                b'2' if spotted && tile == 1 && x < 3 && y < 6 => 1,
                c => usize::from(c - b'0'),
            }
        }
        2 if edge >= 2 && y >= 4 => 4 + usize::from(edge == 3),
        5 if y >= 6 => 4,
        5 | 9 if spotted && ((x < 3 && y < 4) || (x > 4 && (2..6).contains(&y))) => 1,
        6 if edge >= 2 && (1..7).contains(&y) => 6 + usize::from(x < 4 && y > 2),
        6 | 7 if y < 2 => {
            if y == 0 {
                0
            } else {
                1
            }
        }
        8 if x < 3 => 5,
        10 | 13 => 4 + usize::from(patch > 3),
        11 if (2..6).contains(&x) && y < 3 => 7,
        11 if (x == 3 || x == 4) && y < 5 => 4,
        11 | 12 | 15 => 5 - usize::from(y > 5 || patch == 1),
        14 => fur - 1,
        _ => fur,
    };
    coat[index]
}

pub(super) fn atlas() -> Vec<u8> {
    let mut all = Vec::new();
    for layer in 0..PALETTES.len() {
        let mut base = [0; BASE_BYTES];
        for (i, rgba) in base.chunks_exact_mut(4).enumerate() {
            let (x, y) = (i % 32, i / 32);
            let rgb = pixel(x / 8 + y / 8 * 4, x % 8, y % 8, layer);
            rgba.copy_from_slice(&((rgb << 8) | 255).to_be_bytes());
        }
        // Siempre 32×32 RGBA8 por construcción. El filtro de F4 promedia en espacio lineal.
        let mips = TileMips::from_base(&base).expect("tamaño fijo del pelaje");
        all.extend_from_slice(mips.bytes());
    }
    all
}

// Distribución común de los dos atlas. El rostro ocupa las casillas 0, 1, 4 y 5.
pub(super) const TEMPLE: u8 = 2;
pub(super) const BACK: u8 = 3;
pub(super) const FLANK: u8 = 6;
pub(super) const BIB: u8 = 7;
pub(super) const CREAM: u8 = 8;
pub(super) const EAR: u8 = 9;
pub(super) const THIGH: u8 = 10;
pub(super) const LEG: u8 = 11;
pub(super) const PAW: u8 = 12;
pub(super) const LIP: u8 = 14;
pub(super) const TAIL: u8 = 15;
pub(super) type Tile = [&'static [u8; 8]; 8];

/// El primer tono es el más oscuro. El noveno es el iris y el décimo, el interior de la oreja.
/// El mapa de índices se recorre una sola vez al cargar cada pelaje, incluso en las crías.
pub(super) fn coats(face: [&[u8; 16]; 16], tiles: [Tile; 12], palettes: [[u32; 10]; 4]) -> Vec<u8> {
    let mut result = Vec::with_capacity(4 * vx_core::tex::mips::TILE_MIP_BYTES);
    for colors in palettes {
        let mut pixels = [0; BASE_BYTES];
        for (i, p) in pixels.chunks_exact_mut(4).enumerate() {
            let (x, y) = (i % 32, i / 32);
            let code = if x < 16 && y < 16 {
                face[y][x]
            } else {
                let slot = (y / 8) * 4 + x / 8;
                let index = if slot < 4 { slot - 2 } else { slot - 4 };
                tiles[index][y % 8][x % 8]
            };
            let rgb = match code {
                b'K' => 0x201c1b,
                b'T' => 0xc17b75,
                b'W' => 0xfff9ec,
                b'0'..=b'9' => colors[usize::from(code - b'0')],
                _ => unreachable!("símbolo interno del pelaje"),
            };
            p.copy_from_slice(&((rgb << 8) | 255).to_be_bytes());
        }
        let mips = TileMips::from_base(&pixels).expect("atlas fijo de 32 × 32");
        result.extend_from_slice(mips.bytes());
    }
    result
}
