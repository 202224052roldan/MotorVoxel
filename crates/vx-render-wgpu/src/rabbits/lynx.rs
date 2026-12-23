//! Malla rígida articulada y atlas de piel pixel art del lince en unidades de 1/32 de bloque.
//!
//! La figura mira hacia −Z con los pies anclados en `y = 0`. La anatomía resalta los rasgos
//! propios del lince de taiga: cuartos traseros altos, patas largas con pies anchos de nieve,
//! patillas faciales, orejas triangulares con penachos negros y cola corta de punta negra.

use super::mesh::{Mesh, FACE, MOUTH, NOSE};
use super::skin::{self, BACK, BIB, CREAM, EAR, FLANK, LEG, LIP, PAW, TAIL, TEMPLE, THIGH};

// Identificadores de articulación compartidos con `lynx.wgsl`.
const TORSO: u16 = 0;
const RUMP: u16 = 1;
const NECK: u16 = 2;
const HEAD: u16 = 3;
const JAW: u16 = 4;
const EAR_L: u16 = 5;
const EAR_R: u16 = 6;
const JOINT_TAIL: u16 = 7;
const FL_UPPER: u16 = 8;
const FL_LOWER: u16 = 9;
const FR_UPPER: u16 = 10;
const FR_LOWER: u16 = 11;
const BL_UPPER: u16 = 12;
const BL_LOWER: u16 = 13;
const BR_UPPER: u16 = 14;
const BR_LOWER: u16 = 15;

pub(super) fn mesh() -> Mesh {
    let mut m = Mesh::default();
    // Pecho cuadrado, vientre claro y grupa ligeramente elevada.
    m.cuboid(
        TORSO,
        [0., 15.45, -5.25],
        [10.55, 10.35, 9.25],
        [BIB, FLANK, FLANK, FLANK, BACK, CREAM],
    );
    m.cuboid(
        TORSO,
        [0., 16.05, 0.45],
        [9.9, 8.45, 7.0],
        [FLANK, FLANK, FLANK, FLANK, BACK, CREAM],
    );
    m.cuboid(
        RUMP,
        [0., 16.7, 7.0],
        [10.2, 8.4, 9.35],
        [FLANK, THIGH, FLANK, FLANK, BACK, CREAM],
    );
    m.angled(
        NECK,
        [0., 18.95, -10.15],
        [8.65, 9.0, 6.95],
        [BIB, BACK, TEMPLE, TEMPLE, BACK, CREAM],
        [-42., 0.],
    );
    m.angled(
        TORSO,
        [0., 14.47, -10.66],
        [6.88, 7.15, 2.25],
        [BIB, CREAM, CREAM, CREAM, CREAM, CREAM],
        [-16., 0.],
    );

    // Perfil felino corto. El puente, el mentón y la nariz conservan caras independientes.
    m.cuboid(
        HEAD,
        [0., 21.38, -13.96],
        [10.25, 8.3, 6.92],
        [FACE, BACK, TEMPLE, TEMPLE, BACK, CREAM],
    );
    m.cuboid(
        HEAD,
        [0., 19.25, -18.08],
        [5.4, 2.04, 2.05],
        [CREAM, CREAM, CREAM, CREAM, TEMPLE, LIP],
    );
    m.cuboid(HEAD, [0., 19.97, -18.83], [2.08, 1.25, 0.74], [NOSE; 6]);
    m.cuboid(
        JAW,
        [0., 17.84, -17.36],
        [4.65, 1.32, 2.91],
        [LIP, LIP, LIP, LIP, MOUTH, CREAM],
    );

    // El movimiento de la cola nace en la grupa. Su último tramo es siempre negro.
    m.angled(
        JOINT_TAIL,
        [0., 18.88, 12.64],
        [2.95, 3.0, 4.9],
        [BACK; 6],
        [24., 0.],
    );
    m.angled(
        JOINT_TAIL,
        [0., 17.78, 15.48],
        [2.88, 2.9, 2.25],
        [TAIL; 6],
        [8., 0.],
    );
    for side in [-1.0_f32, 1.] {
        let (ear, arm, wrist, hip, hock) = if side < 0. {
            (EAR_L, FL_UPPER, FL_LOWER, BL_UPPER, BL_LOWER)
        } else {
            (EAR_R, FR_UPPER, FR_LOWER, BR_UPPER, BR_LOWER)
        };
        // Patillas en abanico. Nacen dentro de la mejilla y acompañan el giro de la cabeza.
        for i in 0..3 {
            let row = i as f32;
            m.angled(
                HEAD,
                [
                    side * (5.57 - 0.13 * row),
                    21.22 - 1.57 * row,
                    -15.53 + 0.12 * row,
                ],
                [2.8, 0.91, 2.5],
                [CREAM; 6],
                [0., -side * (36. + row * 4.)],
            );
        }
        m.ear(
            ear,
            [side * 3.44, 27.02, -13.18],
            [3.62, 4.17, 1.82],
            [EAR, BACK, EAR, EAR, TAIL, BACK],
            1.16,
        );
        m.angled(
            ear,
            [side * 4.37, 30.25, -13.15],
            [0.69, 3.40, 0.96],
            [TAIL; 6],
            [3., -side * 8.],
        );
        m.angled(
            ear,
            [side * 5.02, 29.74, -13.23],
            [0.61, 2.64, 0.86],
            [TAIL; 6],
            [3., -side * 33.],
        );

        // Los pies anchos se mantienen sobre y=0. El corvejón forma una segunda diagonal.
        let x = side * 3.69;
        m.cuboid(arm, [x, 12.2, -6.91], [3.97, 8.55, 4.32], [THIGH; 6]);
        m.cuboid(wrist, [x, 5.35, -7.15], [3.58, 8.12, 3.52], [LEG; 6]);
        m.cuboid(
            wrist,
            [x, 1.22, -8.18],
            [4.15, 2.44, 5.34],
            [PAW, CREAM, PAW, PAW, CREAM, CREAM],
        );
        m.cuboid(
            hip,
            [x, 14.34, 7.11],
            [4.5, 10.1, 7.21],
            [THIGH, THIGH, THIGH, THIGH, BACK, LEG],
        );
        m.angled(
            hock,
            [x, 7.74, 8.61],
            [3.63, 7.18, 3.49],
            [LEG; 6],
            [-38., 0.],
        );
        m.angled(
            hock,
            [x, 3.53, 9.94],
            [3.49, 5.41, 3.4],
            [LEG; 6],
            [12., 0.],
        );
        m.cuboid(
            hock,
            [x, 1.20, 8.83],
            [4.28, 2.4, 5.42],
            [PAW, CREAM, PAW, PAW, CREAM, CREAM],
        );
    }
    m.shade_contacts();
    m
}

/// Rostro de 16 × 16, doce recuadros de 8 × 8 y paletas de la lámina de pelajes.
pub(super) fn atlas() -> Vec<u8> {
    skin::coats(
        [
            b"3334433333344333",
            b"3333442332443333",
            b"3433332332333343",
            b"3333455335543333",
            b"3333455335543333",
            b"3222223333222223",
            b"31KKKK3333KKKK13",
            b"318WWK3333KWW813",
            b"5588KK3443KK8855",
            b"5688KK3443KK8865",
            b"5666653443566665",
            b"3344455555544433",
            b"2333456666543332",
            b"6655556666555566",
            b"6666655555566666",
            b"6766666666666676",
        ],
        [
            // Sien
            [
                b"33344433",
                b"33233333",
                b"33333311",
                b"23334323",
                b"34333333",
                b"33433233",
                b"55331133",
                b"66533334",
            ],
            // Lomo
            [
                b"34433343",
                b"31333433",
                b"33341133",
                b"43323343",
                b"44133333",
                b"33333314",
                b"33312333",
                b"44333443",
            ],
            // Costado
            [
                b"44333433",
                b"33134331",
                b"33233133",
                b"43333123",
                b"31343333",
                b"32331432",
                b"43333343",
                b"66556655",
            ],
            // Pechera
            [
                b"66677666",
                b"66666666",
                b"66666666",
                b"66666666",
                b"66666666",
                b"56677665",
                b"45666654",
                b"34566543",
            ],
            // Crema
            [
                b"66776666",
                b"66666676",
                b"66666666",
                b"66666566",
                b"56666666",
                b"66676766",
                b"66666666",
                b"66665666",
            ],
            // Oreja
            [
                b"KKKKKKKK",
                b"KKKKKKKK",
                b"00KKKK00",
                b"02555520",
                b"22599522",
                b"24599542",
                b"35599553",
                b"35999953",
            ],
            // Muslo
            [
                b"34433343",
                b"33113323",
                b"43123343",
                b"33333133",
                b"31333233",
                b"32343334",
                b"43331133",
                b"44333433",
            ],
            // Caña
            [
                b"23113332",
                b"43333433",
                b"33344333",
                b"11333321",
                b"23344333",
                b"33433333",
                b"33333344",
                b"33344443",
            ],
            // Dedos
            [
                b"66666666",
                b"66667666",
                b"66666666",
                b"66666666",
                b"65566556",
                b"65566556",
                b"65566556",
                b"55555555",
            ],
            // Trufa e interior de la mandíbula
            [
                b"00000000",
                b"KKKKKKKK",
                b"KKKKKKKK",
                b"KKKKKKKK",
                b"K0TTTT0K",
                b"KTTTTTTK",
                b"KTTTTTTK",
                b"K0TTTT0K",
            ],
            // Labio
            [
                b"00000000",
                b"00000000",
                b"00000000",
                b"00000000",
                b"55555555",
                b"66677666",
                b"66666666",
                b"66666666",
            ],
            // Punta
            [
                b"KKKKKKKK",
                b"KKKKKKKK",
                b"KKKKKKKK",
                b"KKKKKKKK",
                b"KKKKKKKK",
                b"KKKKKKKK",
                b"KKKKKKKK",
                b"KKKKKKKK",
            ],
        ],
        [
            // Ocre
            [
                0x57321e, 0x824c2c, 0xa66d3b, 0xdb9855, 0xe9ab68, 0xe8d1b2, 0xfaedd9, 0xfff5e8,
                0xf6bf43, 0xd99b8f,
            ],
            // Gris
            [
                0x514c4c, 0x656365, 0x8a898b, 0xb9b9ba, 0xcdcdca, 0xd3cabb, 0xeeeae1, 0xfaf6ef,
                0xe5cb76, 0xb48686,
            ],
            // Rojizo
            [
                0x44241a, 0x6d311d, 0x903e23, 0xb75f35, 0xcb7646, 0xd7ad86, 0xeed5ba, 0xf8e3c8,
                0xe9a544, 0xbd8170,
            ],
            // Crema
            [
                0x835b40, 0xb08b6c, 0xc3a281, 0xe6ceb1, 0xefdcc6, 0xe5d9c9, 0xfbf4eb, 0xfffdfc,
                0xe7b75e, 0xcf9c90,
            ],
        ],
    )
}
