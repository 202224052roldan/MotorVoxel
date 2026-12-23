// Oclusión de las luces móviles contra la rejilla (ADR-007, fase O2).
//
// Es el MISMO recorrido que la referencia de CPU `vx_render::occlusion` (O1), y las pruebas
// lo comparan contra ella:
//   * coste 0 pasa, 15 corta, k multiplica por 0.75^k (agua, hojas y piezas finas valen 1);
//   * las dos celdas extremo no cuentan (la de aire del píxel y la de la luz);
//   * si el rayo cruza una arista o una esquina, manda la celda lateral más abierta;
//   * fuera del volumen o sin datos, 0 (no ocluye); tope de 64 celdas.
//
// Sin indexación dinámica de vectores: GL en la Intel HD 4600 la compila mal (PR #46). Los
// ejes se tratan con `select` y comparaciones por componente.
//
// Grupo 3: binding 0 = luces (P6), 1 = volumen R8Uint 128x64x128 (toroidal: texel = celda
// mod tamaño), 2 = origen del volumen (celda mínima).

@group(3) @binding(1) var occ_volume: texture_3d<u32>;
struct OcclusionU {
    origin: vec4<i32>, // xyz = celda de mundo mínima del volumen; w sin uso
};
@group(3) @binding(2) var<uniform> occ: OcclusionU;

const OCC_SIZE: vec3<i32> = vec3<i32>(128, 64, 128);
const OCC_OPAQUE: u32 = 15u;
const OCC_FILTER: f32 = 0.75;
const OCC_MAX_STEPS: i32 = 64;
const OCC_TIE_EPS: f32 = 1.0e-6;
const OCC_FAR: f32 = 1.0e30;

fn occ_cost(cell: vec3<i32>) -> u32 {
    let rel = cell - occ.origin.xyz;
    if any(rel < vec3<i32>(0)) || any(rel >= OCC_SIZE) {
        return 0u;
    }
    let texel = ((cell % OCC_SIZE) + OCC_SIZE) % OCC_SIZE;
    return textureLoad(occ_volume, texel, 0).r;
}

fn occ_attenuation(cost: u32) -> f32 {
    if cost == 0u {
        return 1.0;
    }
    if cost >= OCC_OPAQUE {
        return 0.0;
    }
    var factor = 1.0;
    for (var k: u32 = 0u; k < cost; k = k + 1u) {
        factor = factor * OCC_FILTER;
    }
    return factor;
}

// Luz que llega de la cara (punto `world` con normal `normal`) al centro `light`, en 0..1.
fn light_visibility(world: vec3<f32>, normal: vec3<f32>, light: vec3<f32>) -> f32 {
    // El punto se desplaza a la celda de aire de su cara, como asume la referencia de CPU.
    let start = world + normal * 1.0e-3;
    var cell = vec3<i32>(floor(start));
    let end = vec3<i32>(floor(light));
    let dir = light - start;
    let moving = dir != vec3<f32>(0.0);
    let dir_step = vec3<i32>(sign(dir));
    let safe_dir = select(vec3<f32>(1.0), dir, moving);
    let t_delta = select(vec3<f32>(OCC_FAR), abs(vec3<f32>(1.0) / safe_dir), moving);
    let ahead = select(vec3<f32>(0.0), vec3<f32>(1.0), dir > vec3<f32>(0.0));
    var t_max = select(
        vec3<f32>(OCC_FAR),
        (vec3<f32>(cell) + ahead - start) / safe_dir,
        moving,
    );
    var visible = 1.0;
    for (var i: i32 = 0; i < OCC_MAX_STEPS; i = i + 1) {
        if all(cell == end) {
            break;
        }
        let t = min(t_max.x, min(t_max.y, t_max.z));
        if t > 1.0 {
            break;
        }
        let tie = (t_max - vec3<f32>(t)) <= vec3<f32>(OCC_TIE_EPS);
        let tied = select(0u, 1u, tie.x) + select(0u, 1u, tie.y) + select(0u, 1u, tie.z);
        if tied > 1u {
            // Arista o esquina: subconjuntos propios no vacíos de los ejes empatados.
            let sx = select(vec3<i32>(0), vec3<i32>(dir_step.x, 0, 0), tie.x);
            let sy = select(vec3<i32>(0), vec3<i32>(0, dir_step.y, 0), tie.y);
            let sz = select(vec3<i32>(0), vec3<i32>(0, 0, dir_step.z), tie.z);
            var open = OCC_OPAQUE;
            if tie.x {
                open = min(open, occ_cost(cell + sx));
            }
            if tie.y {
                open = min(open, occ_cost(cell + sy));
            }
            if tie.z {
                open = min(open, occ_cost(cell + sz));
            }
            if tied == 3u {
                open = min(open, occ_cost(cell + sx + sy));
                open = min(open, occ_cost(cell + sx + sz));
                open = min(open, occ_cost(cell + sy + sz));
            }
            visible = visible * occ_attenuation(open);
            if visible == 0.0 {
                return 0.0;
            }
        }
        cell = cell + select(vec3<i32>(0), dir_step, tie);
        t_max = t_max + select(vec3<f32>(0.0), t_delta, tie);
        if all(cell == end) {
            break;
        }
        visible = visible * occ_attenuation(occ_cost(cell));
        if visible == 0.0 {
            return 0.0;
        }
    }
    return visible;
}
