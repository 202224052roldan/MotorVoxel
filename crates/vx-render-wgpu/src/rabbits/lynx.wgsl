// Animación esquelética por vértice del lince de taiga.
// Concatenado tras el prólogo compartido (Camera, Vertex, Surface, turn) y antes del fragmento.
// Convención de `turn(a)` en plano YZ: a > 0 eleva −Z (hocico arriba), baja +Z (cola abajo)
// y adelanta −Y (pata hacia −Z); a < 0 baja −Z, levanta +Z y retrasa −Y.

fn lynx_rot_yz(p: vec3<f32>, pivot: vec2<f32>, angle: f32) -> vec3<f32> {
    let r = turn(angle);
    return vec3<f32>(p.x, pivot + r * (p.yz - pivot));
}

fn lynx_dir_yz(n: vec3<f32>, angle: f32) -> vec3<f32> {
    let r = turn(angle);
    return vec3<f32>(n.x, r * n.yz);
}

fn lynx_rot_xz(p: vec3<f32>, pivot: vec2<f32>, angle: f32) -> vec3<f32> {
    let r = turn(angle);
    let xz = pivot + r * (p.xz - pivot);
    return vec3<f32>(xz.x, p.y, xz.y);
}

fn lynx_dir_xz(n: vec3<f32>, angle: f32) -> vec3<f32> {
    let r = turn(angle);
    let xz = r * n.xz;
    return vec3<f32>(xz.x, n.y, xz.y);
}

fn lynx_rot_xy(p: vec3<f32>, pivot: vec2<f32>, angle: f32) -> vec3<f32> {
    let r = turn(angle);
    return vec3<f32>(pivot + r * (p.xy - pivot), p.z);
}

fn lynx_dir_xy(n: vec3<f32>, angle: f32) -> vec3<f32> {
    let r = turn(angle);
    return vec3<f32>(r * n.xy, n.z);
}

fn lynx_safe_normalize(n: vec3<f32>) -> vec3<f32> {
    let len_sq = dot(n, n);
    if len_sq > 1e-8 {
        return n * inverseSqrt(len_sq);
    }
    return vec3<f32>(0.0, 1.0, 0.0);
}

// Pulso suave (sin^8 positivo) para sacudidas puntuales de oreja sin usar `pow`.
fn lynx_pulse8(x: f32) -> f32 {
    let s = max(0.0, sin(x));
    let s2 = s * s;
    let s4 = s2 * s2;
    return s4 * s4;
}

// Transformación rígida de un segmento del tronco alrededor de la bisagra lumbar.
fn lynx_body_pos(
    p: vec3<f32>,
    spine: vec3<f32>,
    pitch: f32,
    yaw: f32,
    roll: f32,
    shift: vec3<f32>,
) -> vec3<f32> {
    var q = lynx_rot_yz(p, spine.yz, pitch);
    q = lynx_rot_xz(q, spine.xz, yaw);
    q = lynx_rot_xy(q, spine.xy, roll);
    return q + shift;
}

fn lynx_body_dir(n: vec3<f32>, pitch: f32, yaw: f32, roll: f32) -> vec3<f32> {
    var d = lynx_dir_yz(n, pitch);
    d = lynx_dir_xz(d, yaw);
    return lynx_dir_xy(d, roll);
}

// Zancada de pata delantera: transición continua de paso sigiloso/trote a galope felino rotatorio.
fn lynx_front_stride(
    trot_ph: f32,
    gallop_ph: f32,
    trot_w: f32,
    gallop_w: f32,
    stalk_damp: f32,
) -> vec2<f32> {
    let st = sin(trot_ph);
    let ct = cos(trot_ph);
    let lift_t = max(0.0, ct);
    let stance_t = max(0.0, -ct);
    let u_trot = 0.44 * st * stalk_damp;
    let l_trot = (-0.64 * lift_t + 0.14 * stance_t) * stalk_damp;

    let sg = sin(gallop_ph);
    let cg = cos(gallop_ph);
    let lift_g = max(0.0, cg);
    let push_g = max(0.0, -sg);
    let u_gal = 0.78 * sg + 0.10 * lift_g;
    let l_gal = -0.82 * lift_g + 0.18 * push_g;

    return vec2<f32>(u_trot * trot_w + u_gal * gallop_w, l_trot * trot_w + l_gal * gallop_w);
}

// Zancada de pata trasera: pistón felino potente con máxima extensión al despegar.
fn lynx_back_stride(
    trot_ph: f32,
    gallop_ph: f32,
    trot_w: f32,
    gallop_w: f32,
    stalk_damp: f32,
) -> vec2<f32> {
    let st = sin(trot_ph);
    let ct = cos(trot_ph);
    let lift_t = max(0.0, ct);
    let push_t = max(0.0, -st);
    let u_trot = 0.46 * st * stalk_damp;
    let l_trot = (-0.68 * lift_t + 0.18 * push_t) * stalk_damp;

    let sg = sin(gallop_ph);
    let cg = cos(gallop_ph);
    let lift_g = max(0.0, cg);
    let drive_g = max(0.0, -sg);
    let u_gal = 0.86 * sg - 0.08 * drive_g;
    let l_gal = -0.92 * lift_g + 0.34 * drive_g;

    return vec2<f32>(u_trot * trot_w + u_gal * gallop_w, l_trot * trot_w + l_gal * gallop_w);
}

// Brazada de nado con recuperación flexionada y empuje amplio del pie de nieve.
fn lynx_swim_leg(ph: f32, is_front: bool) -> vec2<f32> {
    let s = sin(ph);
    let rec = max(0.0, cos(ph));
    if is_front {
        return vec2<f32>(0.36 + 0.46 * s, -0.34 - 0.56 * rec);
    }
    return vec2<f32>(-0.30 + 0.44 * s, -0.44 - 0.50 * rec);
}

@vertex
fn vs_main(v: Vertex) -> Surface {
    let joint_id = v.joint_ambient.x;
    let pi = 3.14159265;
    let phase = v.motion.x;
    let step = clamp(v.motion.y, 0.0, 1.0);
    let swim = clamp(-v.motion.z, 0.0, 1.0);
    let air = clamp(v.motion.z, 0.0, 1.0);
    let dry = 1.0 - swim;
    let ground = dry * (1.0 - air);
    let idle = v.motion.w;
    let vy = clamp(v.light_coat_pitch.w, -1.0, 1.0);

    // Empaquetado exacto recibido desde la CPU en `light_coat_pitch.z`.
    let bits = u32(v.light_coat_pitch.z);
    let attack_raw = bits & 31u;
    let stalk_raw = f32((bits >> 5u) & 31u) / 31.0;
    let gesture = f32((bits >> 10u) & 31u) / 31.0;
    let inspecting = (bits & (1u << 23u)) != 0u;
    let land_raw = f32((bits >> 15u) & 31u) / 31.0;
    let juv = f32((bits >> 20u) & 1u);

    // Fases de emboscada: compresión baja -> salto explosivo con extensión trasera -> captura delantera.
    let attack_on = select(0.0, 1.0, attack_raw > 0u) * dry;
    let attack_t = f32(attack_raw) / 31.0;
    let atk_coil = smoothstep(0.0, 0.14, attack_t) * (1.0 - smoothstep(0.18, 0.34, attack_t)) * attack_on;
    let atk_spring = smoothstep(0.20, 0.36, attack_t) * (1.0 - smoothstep(0.52, 0.72, attack_t)) * attack_on;
    let atk_slam = smoothstep(0.46, 0.60, attack_t) * (1.0 - smoothstep(0.72, 0.96, attack_t)) * attack_on;
    let atk_env = clamp(atk_coil + atk_spring + atk_slam, 0.0, 1.0);
    let atk_rake = sin(attack_t * 18.849556) * atk_slam;

    // Pesos de comportamiento suavizados para evitar conflictos entre poses simultáneas.
    let weight = gesture * ground * (1.0 - atk_env);
    let eat = select(weight, 0.0, inspecting);
    let observe = select(0.0, weight, inspecting) * (1.0 - stalk_raw);
    let stalk = stalk_raw * ground * (1.0 - 0.85 * eat) * (1.0 - 0.85 * atk_env);
    let land = land_raw * ground;

    // Régimen de marcha: paso/trote diagonal (step ~0.5) hacia galope felino rotatorio (step ~1.0).
    let move_damp = ground * (1.0 - 0.85 * atk_env) * (1.0 - 0.75 * eat);
    let gallop_blend = smoothstep(0.48, 0.92, step) * (1.0 - 0.80 * stalk);
    let step_amp = smoothstep(0.0, 0.16, step) * mix(0.45, 1.0, step);
    let trot_w = step_amp * (1.0 - gallop_blend) * move_damp;
    let gallop_w = step_amp * gallop_blend * move_damp;
    let stalk_damp = 1.0 - 0.35 * stalk;

    // Fases de salto físico en aire: impulso, arco en ápice y caída preparada para aterrizar.
    let ascend = clamp(vy, 0.0, 1.0) * air;
    let descend = clamp(-vy, 0.0, 1.0) * air;
    let apex = (1.0 - abs(vy)) * air;

    // Armónicos enteros del ciclo de reposo (10 s) para continuidad exacta en 0..2π.
    let breath = sin(3.0 * idle);
    let calm_w = ground * (1.0 - 0.75 * step) * (1.0 - weight) * (1.0 - atk_env);
    let ear_flick_l = lynx_pulse8(idle + 0.7) * sin(8.0 * idle);
    let ear_flick_r = lynx_pulse8(idle + 3.6) * sin(7.0 * idle);
    let chew = sin(6.0 * idle);
    let chew_tug = sin(3.0 * idle);

    // Agazapado anatómico: codos hacia atrás y rodillas hacia delante manteniendo pies en y = 0.
    let crouch_f = clamp(
        0.92 * stalk + 0.82 * land + 0.88 * eat + 0.95 * atk_coil + 0.65 * atk_slam,
        0.0,
        1.08,
    );
    let crouch_b = clamp(
        0.96 * stalk + 0.78 * land + 0.56 * eat + 1.05 * atk_coil + 0.45 * atk_slam,
        0.0,
        1.12,
    );
    let u_crouch_f = -0.82 * crouch_f;
    let l_crouch_f = 1.42 * crouch_f;
    let u_crouch_b = 0.86 * crouch_b;
    let l_crouch_b = -1.42 * crouch_b;
    let drop_f = 14.6 - (6.0 * cos(u_crouch_f) + 8.6 * cos(u_crouch_f + l_crouch_f));
    let drop_b = 16.4 - (6.6 * cos(u_crouch_b) + 9.8 * cos(u_crouch_b + l_crouch_b));

    // Flexión elástica de la columna felina durante el galope (arqueo al recoger, estiramiento al lanzar).
    let spine_flex = sin(phase + 0.25) * gallop_w;
    let trot_bob = (abs(sin(phase)) - 0.5) * 0.65 * trot_w * stalk_damp;
    let gallop_bob = (0.55 * sin(phase + 0.55) + 0.35) * 1.15 * gallop_w;
    let swim_bob = 0.55 * sin(2.0 * idle) * swim;

    // Puntos pivote compartidos con `lynx.rs`.
    let p_spine = vec3<f32>(0.0, 16.0, 1.5);
    let p_neck = vec3<f32>(0.0, 18.0, -9.2);
    let p_head = vec3<f32>(0.0, 21.0, -12.0);
    let p_jaw = vec3<f32>(0.0, 18.0, -16.3);

    // Cinemática del tronco delantero (tórax) y trasero (pelvis) unidos en `p_spine`.
    let base_spine_dy = -0.5 * (drop_f + drop_b) * ground
        + trot_bob
        + gallop_bob
        + 2.4 * atk_spring
        + swim_bob;
    let base_spine_dz = 1.6 * atk_coil - 1.4 * atk_slam - 0.5 * atk_spring;
    let crouch_pitch = (drop_b - drop_f) / 14.4 * ground;
    let air_pitch = 0.36 * ascend - 0.38 * descend;

    let torso_pitch = crouch_pitch
        + 0.016 * breath * calm_w
        + 0.24 * spine_flex
        + air_pitch
        - 0.14 * land
        - 0.18 * eat
        - 0.06 * atk_coil
        + 0.32 * atk_spring
        - 0.22 * atk_slam
        + 0.06 * swim;
    let rump_pitch = crouch_pitch
        + 0.008 * breath * calm_w
        - 0.26 * spine_flex
        + air_pitch * 0.92
        + 0.06 * land
        + 0.08 * eat
        + 0.08 * atk_coil
        - 0.24 * atk_spring
        + 0.08 * atk_slam
        + 0.02 * swim;

    // Balanceo sinuoso de hombros y caderas al caminar, y leve rolido alterno al nadar.
    let torso_yaw = 0.075 * sin(phase) * trot_w * stalk_damp;
    let rump_yaw = -0.075 * sin(phase) * trot_w * stalk_damp;
    let swim_roll_phase = mix(4.0 * idle, phase, smoothstep(0.0, 0.25, step));
    let torso_roll = 0.045 * cos(phase) * trot_w * stalk_damp + 0.095 * sin(swim_roll_phase) * swim;
    let rump_roll = -0.04 * cos(phase) * trot_w * stalk_damp - 0.075 * sin(swim_roll_phase) * swim;

    let torso_shift = vec3<f32>(0.0, base_spine_dy + 0.20 * breath * calm_w, base_spine_dz);
    let rump_shift = vec3<f32>(0.0, base_spine_dy + 0.08 * breath * calm_w, base_spine_dz);

    // Ángulos de cuello, cabeza, mandíbula y orejas.
    // Explora a ambos lados con la cabeza erguida y orienta una oreja hacia el giro.
    let scan = sin(4.0 * idle) * observe;
    let neck_pitch = 0.02 * breath * calm_w
        + 0.16 * observe
        - 0.28 * stalk
        - 0.18 * gallop_w
        - (0.51 + 0.08 * chew_tug) * eat
        - 0.12 * land
        + 0.16 * ascend
        - 0.14 * descend
        + 0.10 * atk_coil
        - 0.16 * atk_spring
        - 0.28 * atk_slam
        + 0.44 * swim;

    // Estabilización de cabeza al acechar y galopar para fijar la mirada en el objetivo.
    let stab = clamp(stalk + 0.75 * gallop_w, 0.0, 1.0);
    let head_counter = -(torso_pitch + neck_pitch) * stab;
    let head_pitch = head_counter
        + 0.09 * observe
        + 0.03 * sin(2.0 * idle) * calm_w * (1.0 - stalk)
        - 0.04 * stalk
        + (-0.18 + 0.11 * chew) * eat
        + 0.26 * descend
        - 0.14 * ascend
        + 0.14 * atk_spring
        + 0.16 * atk_slam
        - 0.28 * swim;
    let head_yaw = (0.16 * sin(idle) + 0.06 * sin(2.0 * idle)) * calm_w * (1.0 - stalk)
        + 0.64 * scan
        + 0.08 * chew_tug * eat
        + 0.04 * sin(2.0 * idle) * swim;

    let jaw_open = 0.24 * (0.5 + 0.5 * chew) * eat + 0.34 * atk_spring + 0.10 * atk_slam;

    var p = v.position;
    var n = v.normal;

    if joint_id == 0u {
        // Tórax y hombros.
        p = lynx_body_pos(p, p_spine, torso_pitch, torso_yaw, torso_roll, torso_shift);
        n = lynx_body_dir(n, torso_pitch, torso_yaw, torso_roll);
    } else if joint_id == 1u {
        // Pelvis y cuartos traseros altos.
        p = lynx_body_pos(p, p_spine, rump_pitch, rump_yaw, rump_roll, rump_shift);
        n = lynx_body_dir(n, rump_pitch, rump_yaw, rump_roll);
    } else if joint_id == 7u {
        // Cola corta negra: equilibradora al saltar/correr y tensa con latigazo en acecho.
        let tail_pitch = 0.24
            + 0.05 * sin(2.0 * idle) * calm_w
            - 0.18 * stalk
            - 0.26 * gallop_w
            - 0.24 * spine_flex
            - 0.32 * land
            + 0.14 * eat
            - 0.22 * ascend
            - 0.28 * apex
            - 0.35 * descend
            - 0.55 * atk_spring
            + 0.18 * atk_coil
            - 0.24 * swim;
        let tail_yaw = (0.14 * sin(2.0 * idle) + 0.06 * sin(3.0 * idle)) * calm_w
            + 0.24 * sin(6.0 * idle) * stalk
            + 0.12 * sin(2.0 * idle) * eat
            + 0.35 * sin(attack_t * 12.56637) * atk_env
            + 0.22 * sin(swim_roll_phase) * swim;
        let p_tail = vec3<f32>(0.0, 19.8, 10.8);
        p = lynx_rot_yz(p, p_tail.yz, tail_pitch);
        n = lynx_dir_yz(n, tail_pitch);
        p = lynx_rot_xz(p, p_tail.xz, tail_yaw);
        n = lynx_dir_xz(n, tail_yaw);
        p = lynx_body_pos(p, p_spine, rump_pitch, rump_yaw, rump_roll, rump_shift);
        n = lynx_body_dir(n, rump_pitch, rump_yaw, rump_roll);
    } else if joint_id >= 2u && joint_id <= 6u {
        // Cadena jerárquica cefálica: orejas/mandíbula -> cabeza -> cuello -> tórax.
        if joint_id == 4u {
            p = lynx_rot_yz(p, p_jaw.yz, -jaw_open);
            n = lynx_dir_yz(n, -jaw_open);
        } else if joint_id == 5u || joint_id == 6u {
            let side = select(-1.0, 1.0, joint_id == 6u);
            let flick = select(ear_flick_l, ear_flick_r, joint_id == 6u) * calm_w;
            let p_ear = vec3<f32>(side * 3.44, 25.0, -13.18);
            // Apertura lateral (en XY: ángulo `-side * splay` inclina la oreja hacia fuera).
            let ear_splay = 0.035
                + 0.12 * stalk
                + 0.16 * land
                + 0.12 * eat
                + 0.28 * atk_env
                + 0.22 * swim
                + 0.14 * flick;
            // Inclinación anteroposterior: en YZ un ángulo positivo inclina la punta (+Y) hacia +Z.
            let ear_back = -0.04
                + 0.20 * side * scan
                + 0.06 * sin(idle) * calm_w
                - 0.16 * stalk
                + 0.26 * gallop_w
                + 0.18 * ascend
                + 0.68 * atk_env
                + 0.34 * swim
                + 0.22 * flick;
            p = lynx_rot_xy(p, p_ear.xy, -side * ear_splay);
            n = lynx_dir_xy(n, -side * ear_splay);
            p = lynx_rot_yz(p, p_ear.yz, ear_back);
            n = lynx_dir_yz(n, ear_back);
        }

        // Cría con cabeza y orejas proporcionalmente más expresivas sin abrir costuras.
        if joint_id >= 3u && juv > 0.0 {
            if joint_id == 5u || joint_id == 6u {
                p.y -= max(0.0, p.y - 25.0) * 0.29;
            }
            p = p_head + (p - p_head) * vec3<f32>(1.22, 1.20, 1.08);
        }

        if joint_id >= 3u {
            p = lynx_rot_yz(p, p_head.yz, head_pitch);
            n = lynx_dir_yz(n, head_pitch);
            p = lynx_rot_xz(p, p_head.xz, head_yaw);
            n = lynx_dir_xz(n, head_yaw);
        }

        p = lynx_rot_yz(p, p_neck.yz, neck_pitch);
        n = lynx_dir_yz(n, neck_pitch);
        p = lynx_body_pos(p, p_spine, torso_pitch, torso_yaw, torso_roll, torso_shift);
        n = lynx_body_dir(n, torso_pitch, torso_yaw, torso_roll);
        // Elevación adicional sutil de cabeza y cuello para mantener el hocico fuera del agua.
        p.y += 0.9 * swim;
    } else {
        // Extremidades de dos segmentos acopladas al hombro o cadera transformados del tronco.
        let is_front = joint_id <= 11u;
        let is_right = joint_id == 10u || joint_id == 11u || joint_id == 14u || joint_id == 15u;
        let is_lower = (joint_id & 1u) == 1u;
        let side = select(-1.0, 1.0, is_right);

        let socket_rest = select(
            vec3<f32>(side * 3.69, 16.4, 7.2),
            vec3<f32>(side * 3.69, 14.6, -7.2),
            is_front,
        );
        let mid_rest = select(
            vec3<f32>(side * 3.69, 9.8, 7.4),
            vec3<f32>(side * 3.69, 8.6, -6.8),
            is_front,
        );
        let paw_sole_z = select(8.83, -8.18, is_front);

        // Posición exacta de la articulación raíz sobre el tronco o pelvis en movimiento.
        let socket_moved = select(
            lynx_body_pos(socket_rest, p_spine, rump_pitch, rump_yaw, rump_roll, rump_shift),
            lynx_body_pos(socket_rest, p_spine, torso_pitch, torso_yaw, torso_roll, torso_shift),
            is_front,
        );

        // Fases por extremidad: diagonal en trote y par delantero/trasero desfasado en galope felino.
        let trot_ph = select(
            phase + select(pi + 0.22, 0.22, is_right),
            phase + select(0.0, pi, is_right),
            is_front,
        );
        let gallop_ph = select(
            phase + pi + select(0.0, 0.44, is_right),
            phase + select(0.0, 0.44, is_right),
            is_front,
        );

        let dry_stride = select(
            lynx_back_stride(trot_ph, gallop_ph, trot_w, gallop_w, stalk_damp),
            lynx_front_stride(trot_ph, gallop_ph, trot_w, gallop_w, stalk_damp),
            is_front,
        );

        // Nado: mezcla suave entre flotación estacionaria (armónico entero 4*idle) y avance por fase.
        let tread_ph = 4.0 * idle + select(select(pi, 0.0, is_right), select(0.0, pi, is_right), is_front);
        let swim_move_ph = phase + select(select(pi, 0.0, is_right), select(0.0, pi, is_right), is_front);
        let swim_leg = mix(
            lynx_swim_leg(tread_ph, is_front),
            lynx_swim_leg(swim_move_ph, is_front),
            smoothstep(0.0, 0.25, step),
        );

        var u_ang = 0.0;
        var l_ang = 0.0;
        var leg_roll = 0.0;

        if is_front {
            // Las manos se adelantan antes de preparar el apoyo de la caída.
            let air_u = 0.48 * ascend + (0.94 + 0.08 * side) * apex + 0.66 * descend;
            let air_l = -0.82 * ascend - 0.18 * apex - 0.12 * descend;
            let atk_u = 1.18 * atk_spring + 0.56 * atk_slam + 0.28 * side * atk_rake;
            let atk_l = 0.18 * atk_spring - 0.20 * atk_slam;
            let dry_u = u_crouch_f * ground + dry_stride.x + air_u + atk_u;
            let dry_l = l_crouch_f * ground + dry_stride.y + air_l + atk_l;
            u_ang = mix(dry_u, swim_leg.x, swim);
            l_ang = mix(dry_l, swim_leg.y, swim);
            // Apertura exterior de zarpas delanteras al capturar, comer o absorber impacto.
            leg_roll = side * (0.22 * atk_spring + 0.12 * eat + 0.08 * land + 0.10 * swim);
        } else {
            let air_u = -0.82 * ascend - 0.64 * apex + 0.34 * descend;
            let air_l = 0.12 * ascend - 0.26 * apex - 0.72 * descend;
            let atk_u = -0.96 * atk_spring + 0.18 * atk_slam;
            let atk_l = 0.16 * atk_spring - 0.22 * atk_slam;
            let dry_u = u_crouch_b * ground + dry_stride.x + air_u + atk_u;
            let dry_l = l_crouch_b * ground + dry_stride.y + air_l + atk_l;
            u_ang = mix(dry_u, swim_leg.x, swim);
            l_ang = mix(dry_l, swim_leg.y, swim);
            leg_roll = side * (0.08 * stalk + 0.06 * land + 0.08 * swim);
        }

        // Cadena local hijo -> padre: codo/rodilla primero, hombro/cadera después.
        if is_lower {
            p = lynx_rot_yz(p, mid_rest.yz, l_ang);
            n = lynx_dir_yz(n, l_ang);
        }
        p = lynx_rot_yz(p, socket_rest.yz, u_ang);
        n = lynx_dir_yz(n, u_ang);
        p = lynx_rot_xy(p, socket_rest.xy, leg_roll);
        n = lynx_dir_xy(n, leg_roll);

        let socket_delta = socket_moved - socket_rest;
        p += socket_delta;

        // Suelo firme en apoyo: evita que los pies atraviesen y = 0 sin aplastar la geometría.
        let ground_lock = ground * (1.0 - atk_spring);
        if ground_lock > 0.001 {
            var sole = vec3<f32>(socket_rest.x, 0.0, paw_sole_z);
            sole = lynx_rot_yz(sole, mid_rest.yz, l_ang);
            sole = lynx_rot_yz(sole, socket_rest.yz, u_ang);
            sole = lynx_rot_xy(sole, socket_rest.xy, leg_roll);
            let sole_y = sole.y + socket_delta.y;
            p.y += max(0.0, -sole_y) * ground_lock;
        }
    }

    // Escala global juvenil alrededor del origen en y = 0 (0.6 en cría, 1.0 en adulto).
    p *= mix(1.0, 0.60, juv) * body_scale;
    n = normalize(n / body_scale);

    // Transformación final idéntica al conejo: orientación yaw, mundo en bloques y cámara.
    let yaw = turn(v.base_yaw.w + 1.570796327);
    let pos = yaw * p.xz;
    let normal = yaw * n.xz;
    var out: Surface;
    out.world = v.base_yaw.xyz + vec3<f32>(pos.x, p.y, pos.y) / 32.0;
    out.normal = lynx_safe_normalize(vec3<f32>(normal.x, n.y, normal.y));
    out.pixel = cam.view_proj * vec4<f32>(out.world, 1.0);
    out.uv = v.uv;
    out.ambient = f32(v.joint_ambient.y) / 65535.0;
    out.light_coat = vec3<f32>(v.light_coat_pitch.xy, f32((u32(v.light_coat_pitch.z) >> 21u) & 3u));
    return out;
}
