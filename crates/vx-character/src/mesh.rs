//! Fusión por hueso y corte de caras internas. La cuadrícula solo vive durante la carga.
use crate::asset::{Layer, Model, Skin};
use bytemuck::{Pod, Zeroable};

#[repr(C)]
#[derive(Debug, Clone, Copy, Pod, Zeroable, PartialEq)]
pub struct Vertex {
    /// XYZ relativos al pivote en 1/32 de unidad local. W selecciona el hueso.
    pub position: [i16; 4],
    pub color: [u8; 4],
    pub normal: [i8; 4],
}

#[derive(Debug, Default)]
pub struct Mesh {
    pub vertices: Vec<Vertex>,
    pub indices: Vec<u32>,
}

#[derive(Clone, Copy)]
pub struct Outfit<'a> {
    pub layers: u16,
    pub grid: u16,
    pub skin: Option<&'a Skin>,
    pub hand_only: bool,
}
impl Model {
    pub fn bake(&self, outfit: Outfit<'_>) -> Result<Mesh, String> {
        self.bake_parts(outfit, false)
    }

    /// La vista desde los ojos necesita también la manga hasta el codo.
    pub fn bake_arm(&self, mut outfit: Outfit<'_>) -> Result<Mesh, String> {
        outfit.hand_only = true;
        self.bake_parts(outfit, true)
    }

    fn bake_parts(&self, outfit: Outfit<'_>, include_forearm: bool) -> Result<Mesh, String> {
        let grid = outfit.grid;
        let layers = outfit.layers | Layer::Body.bit();
        if !(2..=self.limits.resolution.min(256)).contains(&grid) {
            return Err("rejilla fuera de límite".into());
        }
        let mut mesh = Mesh::default();
        let mut budget = self.limits.voxels;
        for (bone, b) in self.rig.bones().iter().enumerate() {
            if outfit.hand_only && b.name != "hand_r" && !(include_forearm && b.name == "fore_r") {
                continue;
            }
            let mut min = [i32::MAX; 3];
            let mut max = [i32::MIN; 3];
            let mut boxes = Vec::new();
            for p in self
                .parts
                .iter()
                .filter(|p| p.bone == bone && layers & p.layer.bit() != 0)
            {
                let ratio = f32::from(grid) / f32::from(p.grid.unwrap_or(self.resolution));
                let mut lo = [0; 3];
                let mut hi = [0; 3];
                for i in 0..3 {
                    lo[i] = (f32::from(p.min[i]) * ratio).round() as i32;
                    hi[i] = ((f32::from(p.min[i]) + f32::from(p.size[i])) * ratio).round() as i32;
                    if hi[i] <= lo[i] {
                        hi[i] = lo[i] + 1;
                    }
                    min[i] = min[i].min(lo[i]);
                    max[i] = max[i].max(hi[i]);
                }
                let volume = (0..3).map(|i| (hi[i] - lo[i]) as usize).product::<usize>();
                budget = budget
                    .checked_sub(volume)
                    .ok_or("volumen de autoría excesivo")?;
                boxes.push((lo, hi, p));
            }
            if boxes.is_empty() {
                continue;
            }
            let dims = [0, 1, 2].map(|i| (max[i] - min[i]) as usize);
            let count = dims.iter().product::<usize>();
            if count > self.limits.voxels || count > self.limits.memory / 16 {
                return Err("volumen de hueso excesivo".into());
            }
            let strides = [1, dims[0], dims[0] * dims[1]];
            let mut cells = vec![0u16; count];
            for (lo, hi, p) in boxes {
                let a = [0, 1, 2].map(|i| (lo[i] - min[i]) as usize);
                let z = [0, 1, 2].map(|i| (hi[i] - min[i]) as usize);
                let material = (p.color as u16 + 1) | if p.layer <= Layer::Skin { 512 } else { 0 };
                for k in a[2]..z[2] {
                    for j in a[1]..z[1] {
                        let base = k * strides[2] + j * strides[1];
                        cells[base + a[0]..base + z[0]].fill(material);
                    }
                }
            }
            let unit = f32::from(self.resolution) / f32::from(grid);
            for face in 0..6 {
                let d = face / 2;
                let (u, v) = ((d + 1) % 3, (d + 2) % 3);
                let (w, h) = (dims[u], dims[v]);
                let positive = face % 2 == 0;
                let mut mask = vec![None; w * h];
                for plane in 0..dims[d] {
                    for (idx, slot) in mask.iter_mut().enumerate() {
                        let (i, j) = (idx % w, idx / w);
                        let k = plane * strides[d] + i * strides[u] + j * strides[v];
                        let cell = cells[k];
                        if cell == 0
                            || if positive {
                                plane + 1 < dims[d] && cells[k + strides[d]] != 0
                            } else {
                                plane > 0 && cells[k - strides[d]] != 0
                            }
                        {
                            continue;
                        }
                        let mut rgb = self.palette[usize::from(cell & 511) - 1];
                        if let Some(skin) = outfit.skin.filter(|_| cell & 512 != 0) {
                            let a = (i as f32 + 0.5) / w as f32;
                            let b = (j as f32 + 0.5) / h as f32;
                            let uv = match face {
                                0 => [1. - b, 1. - a],
                                1 => [b, 1. - a],
                                2 => [a, b],
                                3 => [a, 1. - b],
                                4 => [a, 1. - b],
                                _ => [1. - a, 1. - b],
                            };
                            rgb = skin.sample(bone, face, uv).unwrap_or(rgb);
                        }
                        *slot = Some(rgb);
                    }
                    for idx in 0..mask.len() {
                        let Some([r, g, blue]) = mask[idx] else {
                            continue;
                        };
                        let (i, j) = (idx % w, idx / w);
                        let mut du = 1;
                        while i + du < w && mask[idx + du] == mask[idx] {
                            du += 1;
                        }
                        let mut dv = 1;
                        while j + dv < h && (0..du).all(|x| mask[idx + dv * w + x] == mask[idx]) {
                            dv += 1;
                        }
                        for row in 0..dv {
                            let s = idx + row * w;
                            mask[s..s + du].fill(None);
                        }
                        if mesh.indices.len() / 6 >= self.limits.faces.min(self.limits.memory / 192)
                        {
                            return Err("demasiadas caras visibles".into());
                        }
                        let base = mesh.vertices.len() as u32;
                        let mut normal = [0; 4];
                        normal[d] = if positive { 1 } else { -1 };
                        for (a, c) in [(i, j), (i + du, j), (i + du, j + dv), (i, j + dv)] {
                            let mut vertex = min;
                            vertex[d] += (plane + usize::from(positive)) as i32;
                            vertex[u] += a as i32;
                            vertex[v] += c as i32;
                            let mut position = [0; 4];
                            for axis in 0..3 {
                                let f =
                                    ((vertex[axis] as f32 * unit - b.pivot[axis]) * 32.).round();
                                if f.abs() > 32767. {
                                    return Err("vértice fuera de rango".into());
                                }
                                position[axis] = f as i16;
                            }
                            position[3] = bone as i16;
                            mesh.vertices.push(Vertex {
                                position,
                                color: [r, g, blue, 255],
                                normal,
                            });
                        }
                        let order = if positive {
                            [0, 1, 2, 0, 2, 3]
                        } else {
                            [0, 2, 1, 0, 3, 2]
                        };
                        mesh.indices.extend(order.map(|x| base + x));
                    }
                }
            }
        }
        Ok(mesh)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::asset::Limits;
    const DATA:&[u8]=br#"{"version":1,"resolution":8,"bones":[{"name":"root","parent":null,"pivot":[0,0,0]}],"palette":[[255,0,0],[0,255,0]],"boxes":[{"bone":0,"min":[0,0,0],"size":[2,2,2],"color":0,"layer":"body"},{"bone":0,"min":[2,0,0],"size":[2,2,2],"color":0,"layer":"body"},{"bone":0,"min":[0,0,0],"size":[4,2,2],"color":1,"layer":"coat"}]}"#;
    #[test]
    fn occlusion_and_limits() {
        assert_eq!(size_of::<Vertex>(), 16);
        let model = Model::parse(DATA, Limits::default()).unwrap();
        for layers in [0, Layer::Coat.bit()] {
            let mesh = model
                .bake(Outfit {
                    layers,
                    grid: 8,
                    skin: None,
                    hand_only: false,
                })
                .unwrap();
            assert_eq!(mesh.indices.len(), 36);
            assert!(mesh
                .vertices
                .iter()
                .all(|v| v.color[usize::from(layers != 0)] == 255));
        }
        assert!(Model::parse(
            DATA,
            Limits {
                boxes: 1,
                ..Limits::default()
            }
        )
        .is_err());
        assert!(Skin::png(b"bad", 1, Limits::default()).is_err());
        let small = Model::parse(
            DATA,
            Limits {
                faces: 5,
                ..Limits::default()
            },
        )
        .unwrap();
        assert!(small
            .bake(Outfit {
                layers: 0,
                grid: 8,
                skin: None,
                hand_only: false
            })
            .is_err());
    }
    #[test]
    fn clothing_anchor_and_rejection() {
        let mut m = Model::parse(DATA, Limits::default()).unwrap();
        let garment=br#"{"grid":16,"layer":"coat","palette":[[2,3,4]],"boxes":[{"anchor":"root","offset":[0,0,0],"size":[8,4,4],"color":0}]}"#;
        m.equip(garment).unwrap();
        assert!(m.equip(br#"{"grid":8,"layer":"coat","palette":[[1,2,3]],"boxes":[{"anchor":"x","offset":[0,0,0],"size":[1,1,1],"color":0}]}"#).is_err());
        let mesh = m
            .bake(Outfit {
                layers: 65535,
                grid: 8,
                skin: None,
                hand_only: false,
            })
            .unwrap();
        assert_eq!(mesh.indices.len(), 36);
        assert!(mesh.vertices.iter().all(|v| v.color == [2, 3, 4, 255]));
    }
    #[test]
    fn png_regions() {
        let mut png = Vec::new();
        {
            let mut encoder = png::Encoder::new(&mut png, 6, 1);
            encoder.set_color(png::ColorType::Rgb);
            encoder
                .write_header()
                .unwrap()
                .write_image_data(&[65; 18])
                .unwrap();
        }
        assert!(Skin::png(&png, 2, Limits::default()).is_err());
        let skin = Skin::png(&png, 1, Limits::default()).unwrap();
        let mesh = Model::parse(DATA, Limits::default())
            .unwrap()
            .bake(Outfit {
                layers: 0,
                grid: 8,
                skin: Some(&skin),
                hand_only: false,
            })
            .unwrap();
        assert!(mesh.vertices.iter().all(|v| v.color == [65, 65, 65, 255]));
    }
}
