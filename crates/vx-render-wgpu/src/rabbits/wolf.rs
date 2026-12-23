//! Geometría articulada y pelaje procedural del lobo gris en unidades de 1/32 de bloque.
//! Mira hacia −Z, con las cuatro patas apoyadas en `y = 0`.
use super::mesh::{Mesh, FACE, MOUTH, NOSE};
use super::skin::{self, BACK, BIB, CREAM, EAR, FLANK, LEG, LIP, PAW, TAIL, TEMPLE, THIGH};

// Índices de articulación compartidos con `wolf.wgsl` (jerarquía de 17 pivotes).
const PELVIS: u16 = 0;
const CHEST: u16 = 1;
const NECK: u16 = 2;
const HEAD: u16 = 3;
const JAW: u16 = 4;
const EAR_L: u16 = 5;
const EAR_R: u16 = 6;
const TAIL_BASE: u16 = 7;
const TAIL_TIP: u16 = 8;
const FL_UPPER: u16 = 9;
const FL_LOWER: u16 = 10;
const FR_UPPER: u16 = 11;
const FR_LOWER: u16 = 12;
const BL_UPPER: u16 = 13;
const BL_LOWER: u16 = 14;
const BR_UPPER: u16 = 15;
const BR_LOWER: u16 = 16;

pub(super) fn mesh() -> Mesh {
    let mut m = Mesh::default();
    // El manto forma una sola línea desde la grupa hasta la cruz.
    m.cuboid(
        PELVIS,
        [0., 17.95, 5.65],
        [9.8, 9.0, 13.9],
        [FLANK, FLANK, FLANK, FLANK, BACK, CREAM],
    );
    m.cuboid(
        CHEST,
        [0., 17.55, -4.65],
        [11.5, 11.1, 9.4],
        [BIB, FLANK, FLANK, FLANK, BACK, CREAM],
    );
    m.angled(
        NECK,
        [0., 21.0, -10.2],
        [9.1, 9.4, 8.2],
        [BIB, BACK, TEMPLE, TEMPLE, BACK, CREAM],
        [-45., 0.],
    );
    m.angled(
        NECK,
        [0., 16.65, -11.33],
        [7.85, 7.4, 2.7],
        [BIB, CREAM, CREAM, CREAM, CREAM, CREAM],
        [-29., 0.],
    );

    // Máscara, hocico de puente recto, trufa y mandíbula móvil con labio oscuro.
    m.cuboid(
        HEAD,
        [0., 23.95, -14.75],
        [10.1, 8.7, 7.6],
        [FACE, BACK, TEMPLE, TEMPLE, BACK, CREAM],
    );
    m.cuboid(
        HEAD,
        [0., 22.18, -20.65],
        [4.9, 3.25, 5.05],
        [CREAM, CREAM, CREAM, CREAM, CREAM, LIP],
    );
    m.cuboid(HEAD, [0., 23.0, -23.18], [2.95, 1.9, 1.04], [NOSE; 6]);
    m.cuboid(
        JAW,
        [0., 20.05, -19.84],
        [4.25, 1.3, 5.86],
        [LIP, LIP, LIP, LIP, MOUTH, LIP],
    );

    // La cola cae en dos tramos y se ensancha a media altura.
    m.angled(
        TAIL_BASE,
        [0., 16.1, 14.35],
        [4.25, 4.35, 10.25],
        [BACK, BACK, FLANK, FLANK, BACK, CREAM],
        [55., 0.],
    );
    m.angled(
        TAIL_TIP,
        [0., 10.55, 19.14],
        [4.05, 4.0, 8.35],
        [BACK, TAIL, FLANK, FLANK, BACK, CREAM],
        [34., 0.],
    );
    m.angled(
        TAIL_TIP,
        [0., 8.35, 22.39],
        [3.62, 3.6, 2.5],
        [TAIL; 6],
        [34., 0.],
    );

    for side in [-1.0_f32, 1.] {
        let (ear, arm, wrist, hip, hock) = if side < 0. {
            (EAR_L, FL_UPPER, FL_LOWER, BL_UPPER, BL_LOWER)
        } else {
            (EAR_R, FR_UPPER, FR_LOWER, BR_UPPER, BR_LOWER)
        };
        m.ear(
            ear,
            [side * 3.22, 30.35, -13.15],
            [3.62, 4.65, 2.0],
            [EAR, BACK, TEMPLE, TEMPLE, TAIL, BACK],
            2.30,
        );

        // La mano cae bajo el hombro. El tarso trasero queda detrás de la rodilla.
        let x = side * 3.92;
        m.cuboid(arm, [x, 13.65, -6.3], [3.55, 8.0, 4.05], [THIGH; 6]);
        m.cuboid(wrist, [x, 6.05, -6.25], [3.18, 9.85, 3.23], [LEG; 6]);
        m.cuboid(
            wrist,
            [x, 1.15, -7.15],
            [3.65, 2.3, 4.8],
            [PAW, LEG, PAW, PAW, CREAM, LEG],
        );
        m.cuboid(
            hip,
            [x, 15.58, 8.15],
            [4.4, 10.1, 7.1],
            [THIGH, THIGH, THIGH, THIGH, BACK, LEG],
        );
        m.angled(
            hock,
            [x, 8.65, 10.35],
            [3.32, 7.45, 3.35],
            [LEG; 6],
            [-43., 0.],
        );
        m.angled(hock, [x, 3.9, 12.1], [3.10, 6.32, 3.0], [LEG; 6], [7., 0.]);
        m.cuboid(
            hock,
            [x, 1.12, 10.95],
            [3.6, 2.24, 4.65],
            [PAW, LEG, PAW, PAW, CREAM, LEG],
        );
    }
    m.shade_contacts();
    m
}

/// Rostro de 16 × 16, doce recuadros de 8 × 8 y paletas de la lámina de pelajes.
pub(super) fn atlas() -> Vec<u8> {
    skin::coats(
        [
            b"3334433333333443",
            b"3333333443333333",
            b"3333333443333333",
            b"3333443333443333",
            b"3333663333663333",
            b"3333663443663333",
            b"3388KK3443KK8833",
            b"4488KK3443KK8844",
            b"4488KK3443KK8844",
            b"4556555555556554",
            b"5666655555566665",
            b"6666655665566666",
            b"6677666666667766",
            b"5666656666566665",
            b"5666555665556665",
            b"5555555555555555",
        ],
        [
            // Sien
            [
                b"33332223",
                b"33222333",
                b"22333333",
                b"33344333",
                b"55334322",
                b"66554322",
                b"66555433",
                b"55555433",
            ],
            // Lomo
            [
                b"33222333",
                b"32222333",
                b"33322334",
                b"44322333",
                b"33332233",
                b"33322223",
                b"33222333",
                b"33322333",
            ],
            // Costado
            [
                b"22223333",
                b"33322233",
                b"43332222",
                b"43333222",
                b"34433332",
                b"34443333",
                b"55334443",
                b"66555444",
            ],
            // Pechera
            [
                b"56666665",
                b"56677665",
                b"56666665",
                b"56666665",
                b"45666654",
                b"45566554",
                b"34555543",
                b"34444443",
            ],
            // Crema
            [
                b"66667666",
                b"66566666",
                b"56666666",
                b"56666665",
                b"66666666",
                b"66666666",
                b"66666676",
                b"56666666",
            ],
            // Oreja
            [
                b"00000000",
                b"00000000",
                b"24555542",
                b"32599523",
                b"43599534",
                b"43599534",
                b"43555534",
                b"33444433",
            ],
            // Muslo
            [
                b"33333223",
                b"33433323",
                b"34433333",
                b"34443334",
                b"33333334",
                b"43334443",
                b"44433443",
                b"54444445",
            ],
            // Caña
            [
                b"44555554",
                b"55555555",
                b"55555666",
                b"55666666",
                b"66666666",
                b"66666656",
                b"66665556",
                b"65555666",
            ],
            // Dedos
            [
                b"66666667",
                b"66666666",
                b"66676666",
                b"66666666",
                b"55666556",
                b"55666556",
                b"55666556",
                b"55555555",
            ],
            // Trufa e interior de la mandíbula
            [
                b"00000000",
                b"0KKKKKK0",
                b"KKKKKKKK",
                b"KKKKKKKK",
                b"K0TTTT0K",
                b"KTTTTTTK",
                b"KTTTTTTK",
                b"K0TTTT0K",
            ],
            // Labio
            [
                b"KKKKKKKK",
                b"KKKKKKKK",
                b"00000000",
                b"00000000",
                b"11111111",
                b"11111111",
                b"11111111",
                b"11111111",
            ],
            // Punta
            [
                b"11111111",
                b"11111101",
                b"01111110",
                b"00000111",
                b"01110111",
                b"11111111",
                b"11111101",
                b"11111001",
            ],
        ],
        [
            // Ceniza
            [
                0x463e39, 0x605d5d, 0x777475, 0x9c9996, 0xb2aeaa, 0xccbcac, 0xe9d9c8, 0xfcebdd,
                0xf9bc49, 0xb4968c,
            ],
            // Pardo
            [
                0x442d24, 0x66412d, 0x835135, 0xa36a42, 0xb67f51, 0xd3aa7b, 0xecd2ab, 0xf5e3c9,
                0xf4bd5d, 0xb97b62,
            ],
            // Nieve
            [
                0x757b82, 0x99a0a4, 0xb7bfc2, 0xd9dedd, 0xe9eae8, 0xf0f0eb, 0xf8f8f5, 0xffffff,
                0xe2c792, 0xd4b4ab,
            ],
            // Negro
            [
                0x16141a, 0x201e23, 0x2c292e, 0x39373d, 0x46434a, 0x554f51, 0x625b5b, 0x777073,
                0xfab345, 0x6c5654,
            ],
        ],
    )
}
