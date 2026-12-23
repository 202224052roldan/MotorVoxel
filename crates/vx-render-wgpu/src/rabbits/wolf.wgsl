// Animación procedural del lobo gris (jerarquía de 17 articulaciones).
// Se concatena tras el prólogo compartido de `rabbit.wgsl` (Camera, Vertex, Surface, turn).

fn wolf_pitch_p(p: vec3<f32>, pivot: vec2<f32>, angle: f32) -> vec3<f32> {
    let r = turn(angle);
    return vec3<f32>(p.x, pivot + r * (p.yz - pivot));
}

fn wolf_pitch_n(n: vec3<f32>, angle: f32) -> vec3<f32> {
    return vec3<f32>(n.x, turn(angle) * n.yz);
}

fn wolf_yaw_p(p: vec3<f32>, pivot: vec2<f32>, angle: f32) -> vec3<f32> {
    let xz = pivot + turn(angle) * (p.xz - pivot);
    return vec3<f32>(xz.x, p.y, xz.y);
}

fn wolf_yaw_n(n: vec3<f32>, angle: f32) -> vec3<f32> {
    let xz = turn(angle) * n.xz;
    return vec3<f32>(xz.x, n.y, xz.y);
}

fn wolf_roll_p(p: vec3<f32>, pivot: vec2<f32>, angle: f32) -> vec3<f32> {
    return vec3<f32>(pivot + turn(angle) * (p.xy - pivot), p.z);
}

fn wolf_roll_n(n: vec3<f32>, angle: f32) -> vec3<f32> {
    return vec3<f32>(turn(angle) * n.xy, n.z);
}

// Pulso suave a la octava potencia sin `pow` para evitar indefiniciones en GPU.
fn wolf_pulse8(x: f32) -> f32 {
    let a = max(0.0, x);
    let a2 = a * a;
    let a4 = a2 * a2;
    return a4 * a4;
}

// Ciclo económico de paso y trote: devuelve (ángulo superior, ángulo relativo inferior).
fn wolf_leg_trot(phase: f32, is_front: bool) -> vec2<f32> {
    let s = sin(phase);
    let c = cos(phase);
    let lift = max(0.0, c);
    if is_front {
        return vec2<f32>(0.48 * s, -0.56 * lift - 0.05);
    }
    return vec2<f32>(0.46 * s, -0.44 * lift + 0.12 * max(0.0, s));
}

// Ciclo de galope extendido: gran alcance delantero y empuje trasero con plegado aéreo.
fn wolf_leg_gallop(phase: f32, is_front: bool) -> vec2<f32> {
    let s = sin(phase);
    let c = cos(phase);
    let lift = max(0.0, c);
    if is_front {
        let upper = 0.08 + 0.64 * s;
        let lower = -0.62 * lift - 0.22 * max(0.0, -s) + 0.06 * max(0.0, s);
        return vec2<f32>(upper, lower);
    }
    let upper = -0.04 + 0.68 * s;
    let lower = -0.46 * lift - 0.16 * max(0.0, -s) - 0.20 * max(0.0, s);
    return vec2<f32>(upper, lower);
}

// Remada rítmica en agua: recogida plegada y barrido descendente hacia atrás.
fn wolf_leg_swim(phase: f32, is_front: bool) -> vec2<f32> {
    let s = sin(phase);
    let lift = max(0.0, cos(phase));
    if is_front {
        return vec2<f32>(0.16 + 0.54 * s, -0.38 - 0.50 * lift);
    }
    return vec2<f32>(-0.30 + 0.50 * s, -0.30 - 0.38 * lift);
}

@vertex
fn vs_main(v: Vertex) -> Surface {
    let j = v.joint_ambient.x;
    var p = v.position;
    var n = v.normal;

    // Entradas exactas desde la CPU.
    let phase = v.motion.x;
    let speed = clamp(v.motion.y, 0.0, 1.0);
    let swim = clamp(-v.motion.z, 0.0, 1.0);
    let air = clamp(v.motion.z, 0.0, 1.0);
    let dry = 1.0 - swim;
    let grounded = dry * (1.0 - air);
    let idle = v.motion.w;
    let vel_y = clamp(v.light_coat_pitch.w, -1.0, 1.0);

    let bits = u32(v.light_coat_pitch.z);
    let atk_raw = bits & 31u;
    let atk_t = f32(atk_raw) / 31.0;
    let atk_on = select(0.0, 1.0, atk_raw > 0u);
    let stalk = f32((bits >> 5u) & 31u) / 31.0 * grounded;
    let gesture = f32((bits >> 10u) & 31u) / 31.0 * grounded;
    let inspecting = (bits & (1u << 23u)) != 0u;
    let eat = select(gesture, 0.0, inspecting);
    let sniff = select(0.0, gesture, inspecting) * (1.0 - stalk) * (1.0 - atk_on);
    let land = f32((bits >> 15u) & 31u) / 31.0 * grounded;
    let juv = f32((bits >> 20u) & 1u);

    // Pesos de marcha: paso curioso -> trote diagonal estable -> galope extendido.
    let move_w = smoothstep(0.02, 0.14, speed) * grounded;
    let swim_move = smoothstep(0.02, 0.18, speed);
    let gallop_w = smoothstep(0.60, 0.90, speed);
    let walk_w = (1.0 - smoothstep(0.22, 0.42, speed)) * move_w;
    let stride_amp = mix(0.46, 1.0, smoothstep(0.08, 0.52, speed)) * mix(1.0, 0.72, stalk);
    let rear_lag = mix(1.5707963, 0.0, smoothstep(0.20, 0.42, speed));

    // Fases del salto físico y la caída.
    let rise = clamp(vel_y, 0.0, 1.0) * air;
    let fall = clamp(-vel_y, 0.0, 1.0) * air;
    let apex = (1.0 - abs(vel_y)) * air;

    // Coreografía de mordida: recogida breve, embestida de cuello con fauces abiertas y cierre seco.
    let pi = 3.14159265;
    let windup = sin(clamp(atk_t / 0.26, 0.0, 1.0) * pi) * atk_on;
    let lunge = smoothstep(0.18, 0.38, atk_t) * (1.0 - smoothstep(0.58, 0.98, atk_t)) * atk_on;
    let jaw_open = smoothstep(0.12, 0.35, atk_t) * (1.0 - smoothstep(0.42, 0.50, atk_t)) * atk_on;
    let snap = smoothstep(0.44, 0.50, atk_t) * (1.0 - smoothstep(0.56, 0.82, atk_t)) * atk_on;
    let snarl = smoothstep(0.0, 0.14, atk_t) * (1.0 - smoothstep(0.72, 1.0, atk_t)) * atk_on;

    // Ciclos de reposo en múltiplos enteros de `idle` para continuidad exacta en 10 s.
    let breath = sin(idle * 3.0);
    let calm_w = (1.0 - move_w) * (1.0 - gesture) * (1.0 - stalk) * (1.0 - snarl) * grounded;
    let chew = (0.5 + 0.5 * sin(idle * 8.0)) * eat;
    let ear_flick_l = wolf_pulse8(sin(idle * 2.0 + 0.4)) * calm_w;
    let ear_flick_r = wolf_pulse8(sin(idle * 3.0 + 2.5)) * calm_w;

    // Agachado acumulado (acecho, aterrizaje, alimentación y carga de mordida) sin hundir zarpas.
    let crouch = clamp(0.78 * stalk + 1.0 * land + 0.28 * eat + 0.42 * windup * grounded, 0.0, 1.10);

    // Proporciones de cachorro en espacio local antes de las rotaciones jerárquicas.
    if juv > 0.0 {
        if j >= 3u && j <= 6u {
            let head_root = vec3<f32>(0.0, 23.25, -12.4);
            let h_scale = vec3<f32>(1.26, 1.22, 1.12);
            // Los huesos del hocico se acortan a partir de la frente, sin separar la trufa.
            p.z += max(0.0, -18.0 - p.z) * 0.34;
            if j == 5u || j == 6u {
                p.y -= max(0.0, p.y - 28.1) * 0.36;
            }
            p = head_root + (p - head_root) * h_scale;
            n = normalize(n / h_scale);
        } else if j <= 1u {
            let core = vec3<f32>(0.0, 17.5, 0.5);
            let b_scale = vec3<f32>(1.05, 1.04, 0.92);
            p = core + (p - core) * b_scale;
            n = normalize(n / b_scale);
        } else if j == 7u || j == 8u {
            let tail_root = vec3<f32>(0.0, 18.6, 12.2);
            let t_scale = vec3<f32>(1.0, 1.0, 0.88);
            p = tail_root + (p - tail_root) * t_scale;
            n = normalize(n / t_scale);
        }
    }

    // Ondas de zancada y flexión espinal (lomo estable en trote, flexión amplia en galope).
    let gallop_wave = sin(phase + 0.26) * gallop_w * move_w;
    let gallop_lift = 0.55 * (1.0 + cos(phase + 0.26)) * gallop_w * move_w;
    let trot_bob = abs(sin(phase)) * (1.0 - gallop_w) * move_w;

    // Flexión dinámica de columna (afecta también a los hombros en galope y vuelo).
    let spine_flex = 0.14 * gallop_wave
        - 0.10 * apex
        + 0.10 * rise
        + 0.08 * windup
        - 0.08 * lunge;
    // Inclinación del tórax en posturas apoyadas (solo tronco superior para mantener zarpas en y = 0).
    let chest_lean = -0.12 * stalk - 0.10 * land - 0.16 * eat;

    // 1. Orejas triangulares locales (hijas de la cabeza).
    if j == 5u || j == 6u {
        let side = select(-1.0, 1.0, j == 6u);
        let flick = select(ear_flick_l, ear_flick_r, j == 6u);
        let ear_xy = vec2<f32>(side * 3.24, 28.1);
        let ear_yz = vec2<f32>(28.1, -13.15);
        let splay = 0.035
            + 0.035 * juv
            + 0.14 * flick
            + 0.16 * eat
            + 0.22 * swim
            + 0.24 * snarl
            - 0.08 * stalk;
        let back = 0.04
            + 0.16 * flick
            + 0.12 * (1.0 - gallop_w) * move_w
            + 0.42 * gallop_w * move_w
            + 0.34 * air
            + 0.26 * swim
            + 0.22 * eat
            + 0.72 * snarl
            - 0.24 * stalk;
        p = wolf_roll_p(p, ear_xy, -side * splay);
        n = wolf_roll_n(n, -side * splay);
        p = wolf_pitch_p(p, ear_yz, back);
        n = wolf_pitch_n(n, back);
    }

    // 2. Mandíbula inferior articulada (hija de la cabeza).
    if j == 4u {
        let jaw_pivot = vec2<f32>(20.38, -17.16);
        let pant = 0.05 * (0.5 + 0.5 * sin(phase)) * gallop_w * move_w;
        let jaw_angle = -(0.47 * jaw_open + 0.02 * snap + 0.24 * chew + pant + 0.02 * max(0.0, breath) * calm_w);
        p = wolf_pitch_p(p, jaw_pivot, jaw_angle);
        n = wolf_pitch_n(n, jaw_angle);
    }

    // 3. Cabeza (arrastra cráneo, mandíbula y ambas orejas).
    if j >= 3u && j <= 6u {
        let head_yz = vec2<f32>(23.25, -12.4);
        let head_xz = vec2<f32>(0.0, -12.4);
        let head_xy = vec2<f32>(0.0, 23.25);
        let head_pitch = 0.03 * sin(idle * 2.0) * calm_w
            - 0.06 * walk_w
            + 0.12 * (1.0 - gallop_w) * move_w
            + 0.20 * gallop_w * move_w
            + 0.42 * stalk
            + 0.20 * land
            // Venteo con el hocico elevado y pequeñas inspiraciones.
            + (0.18 + 0.06 * sin(idle * 18.0)) * sniff
            - 0.28 * eat
            + 0.07 * sin(idle * 8.0) * eat
            - 0.30 * swim
            - 0.10 * rise
            + 0.12 * fall
            + 0.18 * lunge
            - 0.10 * snap;
        let head_yaw = 0.10 * sin(idle) * calm_w
            + 0.32 * sin(idle * 5.0) * sniff
            + 0.11 * sin(idle * 3.0) * walk_w
            + 0.11 * sin(idle * 3.0) * eat
            + 0.14 * snap;
        let head_roll = 0.03 * sin(idle) * calm_w + 0.16 * snap;
        p = wolf_pitch_p(p, head_yz, head_pitch);
        n = wolf_pitch_n(n, head_pitch);
        p = wolf_yaw_p(p, head_xz, head_yaw);
        n = wolf_yaw_n(n, head_yaw);
        p = wolf_roll_p(p, head_xy, head_roll);
        n = wolf_roll_n(n, head_roll);
    }

    // 4. Cuello (arrastra toda la cabeza y transmite el impulso hacia delante de la mordida).
    if j >= 2u && j <= 6u {
        let neck_yz = vec2<f32>(20.2, -8.2);
        let neck_xz = vec2<f32>(0.0, -8.2);
        let neck_pitch = 0.025 * breath * calm_w
            - 0.14 * move_w
            - 0.08 * gallop_w * move_w
            - 0.34 * stalk
            - 0.14 * land
            + 0.12 * sniff
            - (0.72 + 0.10 * sin(idle * 8.0)) * eat
            + 0.42 * swim
            + 0.14 * rise
            - 0.12 * fall
            + 0.18 * windup
            - 0.20 * lunge;
        let neck_yaw = 0.04 * sin(idle) * calm_w + 0.05 * sin(idle * 3.0) * walk_w;
        p = wolf_pitch_p(p, neck_yz, neck_pitch);
        n = wolf_pitch_n(n, neck_pitch);
        p = wolf_yaw_p(p, neck_xz, neck_yaw);
        n = wolf_yaw_n(n, neck_yaw);
        // Impulso lineal del cuello durante la mordida, manteniendo el encaje en los hombros.
        p.z += 0.6 * windup - 1.2 * lunge;
    }

    // 5. Extremidades (codo/rodilla locales y luego hombro/cadera).
    if j >= 9u && j <= 12u {
        let is_right = j >= 11u;
        let side = select(-1.0, 1.0, is_right);
        let diag_off = select(0.0, pi, is_right);
        let leg_phase_trot = phase + diag_off;
        let leg_phase_gal = phase + select(0.0, 0.52, is_right);

        let cyc_trot = wolf_leg_trot(leg_phase_trot, true) * stride_amp;
        let cyc_gal = wolf_leg_gallop(leg_phase_gal, true);
        let cyc_land = mix(cyc_trot, cyc_gal, gallop_w) * move_w;
        let cyc_tread = wolf_leg_swim(idle * 4.0 + diag_off, true) * vec2<f32>(0.65, 0.75);
        let cyc_stroke = wolf_leg_swim(phase + diag_off, true);
        let cyc_sw = mix(cyc_tread, cyc_stroke, swim_move);

        // Al extenderse en el aire, una mano lleva una pequeña ventaja sobre la otra.
        let lead = select(0.10, -0.10, is_right);
        let air_u = 0.56 * rise + (0.98 + lead) * apex + 0.62 * fall;
        let air_l = -0.80 * rise - 0.20 * apex - 0.14 * fall;
        let crouch_u = -0.52 * crouch;
        let crouch_l = 0.78 * crouch;
        let atk_u = select(0.32, 0.14, is_right) * lunge * grounded;
        let atk_l = -0.22 * lunge * grounded;

        let upper_a = mix(cyc_land.x + crouch_u + air_u + atk_u, cyc_sw.x, swim);
        let lower_a = mix(cyc_land.y + crouch_l + air_l + atk_l, cyc_sw.y, swim);

        if j == 10u || j == 12u {
            let elbow_yz = vec2<f32>(10.4, -6.1);
            p = wolf_pitch_p(p, elbow_yz, lower_a);
            n = wolf_pitch_n(n, lower_a);
        }
        let shoulder_yz = vec2<f32>(16.0, -6.6);
        let shoulder_xy = vec2<f32>(side * 3.92, 16.0);
        p = wolf_pitch_p(p, shoulder_yz, upper_a);
        n = wolf_pitch_n(n, upper_a);
        // Apoyo frontal ligeramente abierto al comer.
        let brace = 0.08 * eat;
        p = wolf_roll_p(p, shoulder_xy, -side * brace);
        n = wolf_roll_n(n, -side * brace);
    }

    if j >= 13u && j <= 16u {
        let is_right = j >= 15u;
        let diag_off = select(pi, 0.0, is_right);
        let leg_phase_trot = phase + diag_off + rear_lag;
        let leg_phase_gal = phase + select(pi, pi + 0.52, is_right);

        let cyc_trot = wolf_leg_trot(leg_phase_trot, false) * stride_amp;
        let cyc_gal = wolf_leg_gallop(leg_phase_gal, false);
        let cyc_land = mix(cyc_trot, cyc_gal, gallop_w) * move_w;
        let cyc_tread = wolf_leg_swim(idle * 4.0 + diag_off, false) * vec2<f32>(0.65, 0.75);
        let cyc_stroke = wolf_leg_swim(phase + diag_off, false);
        let cyc_sw = mix(cyc_tread, cyc_stroke, swim_move);

        let air_u = -0.74 * rise - 0.58 * apex + 0.34 * fall;
        let air_l = -0.18 * rise - 0.25 * apex - 0.52 * fall;
        let crouch_u = 0.68 * crouch;
        let crouch_l = -1.08 * crouch;

        let upper_a = mix(cyc_land.x + crouch_u + air_u, cyc_sw.x, swim);
        let lower_a = mix(cyc_land.y + crouch_l + air_l, cyc_sw.y, swim);

        if j == 14u || j == 16u {
            let knee_yz = vec2<f32>(10.9, 8.25);
            p = wolf_pitch_p(p, knee_yz, lower_a);
            n = wolf_pitch_n(n, lower_a);
        }
        let hip_yz = vec2<f32>(16.6, 8.15);
        p = wolf_pitch_p(p, hip_yz, upper_a);
        n = wolf_pitch_n(n, upper_a);
    }

    // 6. Respiración tranquila, inclinación de postura apoyada y empuje del tórax en la mordida.
    let waist_yz = vec2<f32>(17.8, 1.5);
    if j >= 1u && j <= 6u {
        p.y += 0.22 * breath * calm_w;
        p.z += 0.5 * windup - 1.3 * lunge;
        p = wolf_pitch_p(p, waist_yz, chest_lean);
        n = wolf_pitch_n(n, chest_lean);
    }

    // 7. Flexión dinámica de la columna en la cintura (tórax, cuello, cabeza y patas delanteras).
    if (j >= 1u && j <= 6u) || (j >= 9u && j <= 12u) {
        p = wolf_pitch_p(p, waist_yz, spine_flex);
        n = wolf_pitch_n(n, spine_flex);
    }

    // 8. Cola en dos tramos con retardo de fase (porte bajo natural; timón en carrera y nado).
    let swim_osc = mix(sin(idle * 4.0) * 0.6, sin(phase), swim_move);
    let swim_osc_tip = mix(sin(idle * 4.0 - 0.8) * 0.6, sin(phase - 0.8), swim_move);
    if j == 7u || j == 8u {
        let wag_calm = (1.0 - 0.85 * stalk) * (1.0 - snarl) * dry;
        let base_pitch = 0.04 * sin(idle * 2.0) * calm_w
            - 0.08 * (1.0 - gallop_w) * move_w
            - 0.75 * gallop_w * move_w
            - 0.16 * stalk
            - 0.78 * swim
            + 0.18 * rise
            - 0.79 * apex
            - 0.72 * fall
            - 0.32 * snarl
            + 0.08 * eat;
        let base_yaw = 0.14 * sin(idle * 2.0) * wag_calm * (1.0 - move_w)
            + 0.06 * sin(phase) * move_w
            + 0.22 * swim_osc * swim;

        if j == 8u {
            let tip_yz = vec2<f32>(12.58, 16.55);
            let tip_xz = vec2<f32>(0.0, 16.55);
            let tip_pitch = 0.18 * gallop_w * move_w
                + 0.24 * swim
                + 0.17 * apex
                - 0.12 * snarl
                - 0.10 * fall;
            let tip_yaw = 0.18 * sin(idle * 2.0 - 0.7) * wag_calm * (1.0 - move_w)
                + 0.09 * sin(phase - 0.7) * move_w
                + 0.28 * swim_osc_tip * swim;
            p = wolf_pitch_p(p, tip_yz, tip_pitch);
            n = wolf_pitch_n(n, tip_pitch);
            p = wolf_yaw_p(p, tip_xz, tip_yaw);
            n = wolf_yaw_n(n, tip_yaw);
        }
        let tail_yz = vec2<f32>(18.6, 12.2);
        let tail_xz = vec2<f32>(0.0, 12.2);
        p = wolf_pitch_p(p, tail_yz, base_pitch);
        n = wolf_pitch_n(n, base_pitch);
        p = wolf_yaw_p(p, tail_xz, base_yaw);
        n = wolf_yaw_n(n, base_yaw);
    }

    // 9. Inclinación global del cuerpo (lanzamiento de salto, caída, galope y balanceo en agua).
    let root_yz = vec2<f32>(16.0, 1.5);
    let root_xy = vec2<f32>(0.0, 16.0);
    let root_pitch = -0.10 * gallop_wave
        + 0.26 * rise
        - 0.24 * fall
        - 0.08 * swim;
    let root_roll = 0.065 * swim_osc * swim
        + 0.025 * sin(phase) * (1.0 - gallop_w) * move_w;
    p = wolf_pitch_p(p, root_yz, root_pitch);
    n = wolf_pitch_n(n, root_pitch);
    p = wolf_roll_p(p, root_xy, root_roll);
    n = wolf_roll_n(n, root_roll);

    // Ajuste vertical local de la postura (suspensión de zancada y descenso cuadrático al agacharse).
    let crouch_drop = 1.35 * crouch * crouch + 0.15 * crouch;
    p.y += 0.42 * trot_bob + gallop_lift - crouch_drop;

    // Escala global alrededor del apoyo en (0, 0, 0): 0.6 en juvenil, 1.0 en adulto.
    p *= mix(1.0, 0.60, juv) * body_scale;
    n = normalize(n / body_scale);

    // Transformación final de rumbo, mundo y cámara igual al conejo.
    let yaw = turn(v.base_yaw.w + 1.570796327);
    let pos = yaw * p.xz;
    let normal = yaw * n.xz;
    var out: Surface;
    out.world = v.base_yaw.xyz + vec3<f32>(pos.x, p.y, pos.y) / 32.0;
    out.normal = vec3<f32>(normal.x, n.y, normal.y);
    out.pixel = cam.view_proj * vec4<f32>(out.world, 1.0);
    out.uv = v.uv;
    out.ambient = f32(v.joint_ambient.y) / 65535.0;
    out.light_coat = vec3<f32>(v.light_coat_pitch.xy, f32((u32(v.light_coat_pitch.z) >> 21u) & 3u));
    return out;
}
