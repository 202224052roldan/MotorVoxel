@vertex
fn vs_main(v: Vertex) -> Surface {
    let joint_id = v.joint_ambient.x;
    var p = v.position;
    var n = v.normal;
    let swing = v.motion.x;
    let hop = max(v.motion.y, 0.0);
    let swim = clamp(-v.motion.y, 0.0, 1.0);
    let dry = 1.0 - swim;
    let breath = v.motion.z;
    let ear_w = v.motion.w;
    // La parte entera elige la capa de pelaje (0..2); la fraccionaria empaqueta 18 bits exactos.
    let coat_layer = floor(v.light_coat_pitch.z);
    let packed = u32(round(fract(v.light_coat_pitch.z) * 262144.0));
    let graze = (f32(packed & 31u) / 31.0) * dry;
    let strike_t = f32((packed >> 5u) & 31u) / 31.0;
    let land = (f32((packed >> 10u) & 31u) / 31.0) * dry;
    let juv = f32((packed >> 15u) & 7u) / 7.0;
    let hop_n = clamp(hop / 2.8, 0.0, 1.0) * dry;
    let nibble = breath * graze;
    // Golpe defensivo corto: erguirse rápido, embestida con manotazo alterno y recogida.
    let strike_on = step(0.001, strike_t) * dry;
    let rear = sin(clamp(strike_t * 2.2, 0.0, 1.0) * 3.14159265) * strike_on;
    let lunge = smoothstep(0.12, 0.36, strike_t) * (1.0 - smoothstep(0.46, 1.0, strike_t)) * strike_on;
    let alert = smoothstep(0.0, 0.14, strike_t) * (1.0 - smoothstep(0.68, 1.0, strike_t)) * strike_on;
    let flurry = sin(strike_t * 18.849556) * lunge;
    let limb_side = select(-1.0, 1.0, v.position.x > 0.0);

    // Ajustes locales previos a las articulaciones, manteniendo los pies anclados en y = 0.
    if joint_id == 2u || joint_id == 3u {
        p.y = 19.5 + (p.y - 19.5) * mix(1.0, 0.76, juv);
    } else if joint_id == 1u && v.position.z < -9.6 {
        // Masticación sutil del hocico al pastar sin despegarlo de la cara.
        p.y += 0.35 * nibble;
        p.z -= 0.18 * abs(nibble);
    } else if joint_id == 4u {
        p.y *= 1.0 - 0.22 * land - 0.14 * graze;
    } else if joint_id == 5u {
        p.y *= 1.0 - 0.22 * land - 0.05 * graze - 0.10 * rear;
    }

    // Primero las articulaciones locales, después el grupo padre y el rumbo del cuerpo.
    if joint_id == 2u || joint_id == 3u {
        let side = select(-1.0, 1.0, joint_id == 3u);
        let root = vec2<f32>(side * 2.4, 19.5);
        let ear_splay_dry = 0.13 + ear_w + 0.15 * graze + 0.18 * land + 0.10 * alert + 0.05 * juv;
        let ear_splay_swim = 0.22 + 0.35 * ear_w + 0.03 * breath;
        let ear_splay = mix(ear_splay_dry, ear_splay_swim, swim);
        let ear = turn(-side * ear_splay);
        p = vec3<f32>(root + ear * (p.xy - root), p.z);
        n = vec3<f32>(ear * n.xy, n.z);
        let back_dry = 0.05 + 0.26 * abs(swing) + 0.12 * hop_n + side * ear_w
            + 0.44 * graze - 0.05 * nibble - 0.16 * land + 0.85 * alert;
        let back_swim = 0.32 + 0.06 * abs(swing) + 0.04 * breath
            + 0.03 * side * swing + 0.35 * side * ear_w;
        let back = turn(mix(back_dry, back_swim, swim));
        let hinge = vec2<f32>(19.5, -3.0);
        p = vec3<f32>(p.x, hinge + back * (p.yz - hinge));
        n = vec3<f32>(n.x, back * n.yz);
    }
    var angle = 0.0;
    var pivot = vec2<f32>(9.0, 1.0);
    let calm_breath = breath * (1.0 - graze);
    switch joint_id {
        case 0u: {
            let dry_angle = 0.16 + 0.025 * calm_breath + 0.14 * swing - 0.08 * hop_n
                - 0.20 * land - 0.36 * graze + 0.36 * rear - 0.24 * lunge;
            angle = mix(dry_angle, 0.03 + 0.025 * breath, swim);
        }
        case 6u: {
            let dry_angle = 0.16 + 0.025 * calm_breath + 0.14 * swing + 0.18 * hop_n
                - 0.12 * land - 0.36 * graze + 0.24 * rear - 0.20 * lunge;
            angle = mix(dry_angle, 0.03 + 0.025 * breath, swim);
        }
        case 4u: {
            let dry_angle = 0.11 + 0.62 * swing + 0.15 * hop_n - 0.16 * land - 0.10 * graze
                + 0.65 * rear + 1.05 * lunge + 0.42 * limb_side * flurry;
            angle = mix(dry_angle, 0.28 + 0.50 * limb_side * swing, swim);
            pivot = vec2<f32>(7.0, -5.0);
        }
        case 5u: {
            let dry_angle = -0.58 * swing - 0.14 * hop_n;
            angle = mix(
                dry_angle,
                -0.46 - 0.36 * limb_side * swing - 0.08 * swing * swing,
                swim,
            );
            pivot = vec2<f32>(6.0, 4.5);
        }
        default: {
            let dry_angle = 0.035 * calm_breath - 0.08 * swing + 0.05 * hop_n
                - 0.14 * land - 0.66 * graze + 0.09 * nibble + 0.12 * rear - 0.18 * lunge;
            angle = mix(dry_angle, 0.19 + 0.035 * breath, swim);
            pivot = vec2<f32>(13.0, -4.0);
        }
    }
    let joint = turn(angle);
    p = vec3<f32>(p.x, pivot + joint * (p.yz - pivot));
    n = vec3<f32>(n.x, joint * n.yz);
    // Vaivén suave de cabeza al olfatear la hierba durante el pastoreo.
    if graze > 0.0 && joint_id >= 1u && joint_id <= 3u {
        let sniff = turn(0.14 * ear_w * graze);
        let neck_xz = vec2<f32>(0.0, -4.0);
        let p_xz = neck_xz + sniff * (p.xz - neck_xz);
        let n_xz = sniff * n.xz;
        p = vec3<f32>(p_xz.x, p.y, p_xz.y);
        n = vec3<f32>(n_xz.x, n.y, n_xz.y);
    }
    // Proporciones juveniles: cabeza más grande en proporción, torso compacto y cola ceñida.
    if juv > 0.0 {
        if joint_id >= 1u && joint_id <= 3u {
            let neck = vec3<f32>(0.0, 13.0, -4.0);
            p = neck + (p - neck) * mix(1.0, 1.22, juv);
        } else if joint_id == 0u {
            let core = vec3<f32>(0.0, 9.0, 0.0);
            let body_prop = vec3<f32>(
                mix(1.0, 1.05, juv),
                mix(1.0, 1.03, juv),
                mix(1.0, 0.90, juv),
            );
            p = core + (p - core) * body_prop;
            n = normalize(n / body_prop);
        } else if joint_id == 6u {
            p.z -= 0.7 * juv;
        }
    }
    if joint_id < 4u { p.y += 0.2 * calm_breath; }
    if joint_id >= 1u && joint_id <= 3u {
        p.y += 0.65 * swim - 2.4 * land - 3.8 * graze + 1.6 * rear - 0.5 * lunge;
        p.z += -0.6 * land - 1.4 * graze - 2.8 * lunge;
    } else if joint_id == 0u || joint_id == 6u {
        p.y += -2.0 * land - 1.5 * graze + 1.4 * rear + 0.5 * lunge;
        p.z += -2.4 * lunge;
    } else if joint_id == 4u {
        p.y += 1.8 * rear + 1.6 * lunge;
        p.z += -2.6 * lunge;
    }
    if swim > 0.0 && (joint_id == 0u || joint_id >= 4u) {
        let roll = turn(0.045 * swing * swim);
        let spine = vec2<f32>(0.0, 9.0);
        p = vec3<f32>(spine + roll * (p.xy - spine), p.z);
        n = vec3<f32>(roll * n.xy, n.z);
    }
    let jump = turn(v.light_coat_pitch.w);
    let hip = vec2<f32>(8.0, 0.0);
    p = vec3<f32>(p.x, hip + jump * (p.yz - hip));
    n = vec3<f32>(n.x, jump * n.yz);
    p.y += hop;
    // Escala global alrededor del apoyo de los pies (0, 0, 0): ~0.6 en cría, 1.0 en adulto.
    p *= mix(1.0, 0.60, juv) * body_scale;
    let yaw = turn(v.base_yaw.w + 1.570796327);
    let pos = yaw * p.xz;
    let normal = yaw * n.xz;
    var out: Surface;
    out.world = v.base_yaw.xyz + vec3<f32>(pos.x, p.y, pos.y) / 32.0;
    out.normal = vec3<f32>(normal.x, n.y, normal.y);
    out.pixel = cam.view_proj * vec4<f32>(out.world, 1.0);
    out.uv = v.uv;
    out.ambient = f32(v.joint_ambient.y) / 65535.0;
    out.light_coat = vec3<f32>(v.light_coat_pitch.xy, coat_layer);
    return out;
}
