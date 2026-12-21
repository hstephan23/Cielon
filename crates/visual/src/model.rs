use std::collections::HashMap;
use std::sync::Arc;

use crate::scene::{Material, TextureData, V3};

#[derive(Debug)]
pub struct Model {
    pub(crate) triangles: Vec<Triangle>,
    pub(crate) materials: Vec<ModelMaterial>,
    pub(crate) images: Vec<TextureData>,
    pub(crate) bounds: (V3, V3),
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct Triangle {
    pub(crate) positions: [V3; 3],
    pub(crate) normals: Option<[V3; 3]>,
    pub(crate) uvs: Option<[[f32; 2]; 3]>,
    pub(crate) material: usize,
}

#[derive(Debug, Clone)]
pub(crate) struct ModelMaterial {
    pub(crate) rgb: u32,
    pub(crate) alpha: f32,
    pub(crate) texture: Option<usize>,
    pub(crate) material: Material,
    pub(crate) double_sided: bool,
}

const MAX_TRIANGLES: usize = 400_000;
const MAX_VERTICES: usize = MAX_TRIANGLES * 3;
const MAX_INDICES: usize = MAX_TRIANGLES * 3;
const MAX_NODE_VISITS: usize = 100_000;
const MAX_IMAGES: usize = 256;
const MAX_IMAGE_BYTES: usize = 32 * 1024 * 1024;

fn to_srgb(c: f32) -> f32 {
    let c = c.clamp(0.0, 1.0);
    if c <= 0.0031308 {
        c * 12.92
    } else {
        1.055 * c.powf(1.0 / 2.4) - 0.055
    }
}

fn rgb_of(linear: [f32; 3]) -> u32 {
    let channel = |c: f32| (to_srgb(c) * 255.0).round() as u32;
    channel(linear[0]) << 16 | channel(linear[1]) << 8 | channel(linear[2])
}

type Mat4 = [[f32; 4]; 4];

fn multiply(a: &Mat4, b: &Mat4) -> Mat4 {
    let mut out = [[0.0; 4]; 4];
    for (col, out_col) in out.iter_mut().enumerate() {
        for (row, value) in out_col.iter_mut().enumerate() {
            *value = (0..4).map(|k| a[k][row] * b[col][k]).sum();
        }
    }
    out
}

fn transform_point(m: &Mat4, p: [f32; 3]) -> V3 {
    [
        m[0][0] * p[0] + m[1][0] * p[1] + m[2][0] * p[2] + m[3][0],
        m[0][1] * p[0] + m[1][1] * p[1] + m[2][1] * p[2] + m[3][1],
        m[0][2] * p[0] + m[1][2] * p[1] + m[2][2] * p[2] + m[3][2],
    ]
}

fn transform_normal(m: &Mat4, n: [f32; 3]) -> V3 {
    let v = [
        m[0][0] * n[0] + m[1][0] * n[1] + m[2][0] * n[2],
        m[0][1] * n[0] + m[1][1] * n[1] + m[2][1] * n[2],
        m[0][2] * n[0] + m[1][2] * n[1] + m[2][2] * n[2],
    ];
    let len = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt().max(1e-9);
    [v[0] / len, v[1] / len, v[2] / len]
}

impl Model {
    pub fn parse(bytes: &[u8]) -> Result<Self, String> {
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            Self::parse_unguarded(bytes)
        }))
        .unwrap_or_else(|_| Err("not a usable glTF model: malformed accessors".into()))
    }

    fn parse_unguarded(bytes: &[u8]) -> Result<Self, String> {
        let unusable = |e: gltf::Error| format!("not a usable glTF model: {e}");
        let gltf = gltf::Gltf::from_slice(bytes).map_err(unusable)?;
        let document = gltf.document;
        let buffers = gltf::import_buffers(&document, None, gltf.blob).map_err(unusable)?;
        if document.images().len() > MAX_IMAGES {
            return Err(format!("the model has over {MAX_IMAGES} images"));
        }
        let mut view_cache: HashMap<(usize, usize, usize), Arc<[u8]>> = HashMap::new();
        let mut uri_cache: HashMap<&str, Arc<[u8]>> = HashMap::new();
        let mut total_image_bytes: usize = 0;
        let mut images = Vec::with_capacity(document.images().len());
        for image in document.images() {
            let encoded: Arc<[u8]> = match image.source() {
                gltf::image::Source::View { view, .. } => {
                    let key = (view.buffer().index(), view.offset(), view.length());
                    if let Some(cached) = view_cache.get(&key) {
                        Arc::clone(cached)
                    } else {
                        let slice = buffers
                            .get(key.0)
                            .and_then(|data| data.0.get(key.1..key.1.checked_add(key.2)?));
                        let arc: Arc<[u8]> = if let Some(slice) = slice {
                            total_image_bytes = total_image_bytes
                                .checked_add(slice.len())
                                .filter(|&n| n <= MAX_IMAGE_BYTES)
                                .ok_or_else(|| {
                                    format!(
                                        "the model's embedded images exceed {} MB",
                                        MAX_IMAGE_BYTES / (1024 * 1024)
                                    )
                                })?;
                            Arc::from(slice)
                        } else {
                            Arc::from(Vec::new())
                        };
                        view_cache.insert(key, Arc::clone(&arc));
                        arc
                    }
                }
                gltf::image::Source::Uri { uri, .. } => {
                    if let Some(cached) = uri_cache.get(uri) {
                        Arc::clone(cached)
                    } else {
                        let arc: Arc<[u8]> = if let Some(data) = uri
                            .strip_prefix("data:")
                            .and_then(|rest| rest.split_once(";base64,"))
                            .map(|(_, data)| data)
                        {
                            let est = (data.len() / 4).saturating_mul(3);
                            if total_image_bytes.saturating_add(est) > MAX_IMAGE_BYTES {
                                return Err(format!(
                                    "the model's embedded images exceed {} MB",
                                    MAX_IMAGE_BYTES / (1024 * 1024)
                                ));
                            }
                            use base64::Engine as _;
                            if let Ok(decoded) =
                                base64::engine::general_purpose::STANDARD.decode(data)
                            {
                                total_image_bytes = total_image_bytes
                                    .checked_add(decoded.len())
                                    .filter(|&n| n <= MAX_IMAGE_BYTES)
                                    .ok_or_else(|| {
                                        format!(
                                            "the model's embedded images exceed {} MB",
                                            MAX_IMAGE_BYTES / (1024 * 1024)
                                        )
                                    })?;
                                Arc::from(decoded)
                            } else {
                                Arc::from(Vec::new())
                            }
                        } else {
                            Arc::from(Vec::new())
                        };
                        uri_cache.insert(uri, Arc::clone(&arc));
                        arc
                    }
                }
            };
            images.push(TextureData::Encoded(encoded));
        }
        let materials: Vec<ModelMaterial> = document
            .materials()
            .map(|m| {
                let pbr = m.pbr_metallic_roughness();
                let base = pbr.base_color_factor();
                let emissive = m.emissive_factor();
                let strength = m.emissive_strength().unwrap_or(1.0);
                let glow = emissive.iter().copied().fold(0.0f32, f32::max) * strength;
                let mut rgb = rgb_of([base[0], base[1], base[2]]);
                if glow > 0.0 && base[0].max(base[1]).max(base[2]) < 0.05 {
                    rgb = rgb_of(emissive);
                }
                let glass = m
                    .transmission()
                    .map(|t| t.transmission_factor())
                    .unwrap_or(0.0);
                let alpha = match m.alpha_mode() {
                    gltf::material::AlphaMode::Blend => base[3],
                    gltf::material::AlphaMode::Opaque | gltf::material::AlphaMode::Mask => 1.0,
                };
                ModelMaterial {
                    rgb,
                    alpha,
                    texture: pbr
                        .base_color_texture()
                        .map(|info| info.texture().source().index()),
                    material: Material {
                        roughness: pbr.roughness_factor().clamp(0.02, 1.0),
                        metalness: pbr.metallic_factor().clamp(0.0, 1.0),
                        glow: (glow * 2.0).min(8.0),
                        glass,
                        ior: m.ior().unwrap_or(1.5),
                        dispersion: 0.0,
                    },
                    double_sided: m.double_sided(),
                }
            })
            .chain(std::iter::once(ModelMaterial {
                rgb: 0xcccccc,
                alpha: 1.0,
                texture: None,
                material: Material::default(),
                double_sided: false,
            }))
            .collect();
        let default_material = materials.len() - 1;

        let mut model = Self {
            triangles: Vec::new(),
            materials,
            images,
            bounds: ([f32::INFINITY; 3], [f32::NEG_INFINITY; 3]),
        };
        let scene = document
            .default_scene()
            .or_else(|| document.scenes().next())
            .ok_or("the model has no scene")?;
        let identity: Mat4 = [
            [1.0, 0.0, 0.0, 0.0],
            [0.0, 1.0, 0.0, 0.0],
            [0.0, 0.0, 1.0, 0.0],
            [0.0, 0.0, 0.0, 1.0],
        ];
        let mut stack: Vec<(gltf::Node, Mat4)> =
            scene.nodes().map(|node| (node, identity)).collect();
        let mut visits = 0;
        let mut total_vertices = 0usize;
        let mut total_indices = 0usize;
        while let Some((node, parent)) = stack.pop() {
            visits += 1;
            if visits > MAX_NODE_VISITS {
                return Err("the model's node tree is too large (or loops)".into());
            }
            let world = multiply(&parent, &node.transform().matrix());
            if let Some(mesh) = node.mesh() {
                for primitive in mesh.primitives() {
                    if primitive.mode() != gltf::mesh::Mode::Triangles {
                        continue;
                    }
                    use gltf::accessor::{DataType, Dimensions};
                    use gltf::mesh::Semantic;
                    let shaped =
                        |semantic: Semantic, dimensions: Dimensions, types: &[DataType]| {
                            primitive.get(&semantic).is_some_and(|a| {
                                a.dimensions() == dimensions && types.contains(&a.data_type())
                            })
                        };
                    if !shaped(Semantic::Positions, Dimensions::Vec3, &[DataType::F32])
                        || primitive.indices().is_some_and(|a| {
                            a.dimensions() != Dimensions::Scalar
                                || ![DataType::U8, DataType::U16, DataType::U32]
                                    .contains(&a.data_type())
                        })
                    {
                        continue;
                    }
                    let Some(pos_accessor) = primitive.get(&Semantic::Positions) else {
                        continue;
                    };
                    let pos_count = pos_accessor.count();
                    if pos_count > MAX_VERTICES {
                        return Err(format!("the model has over {MAX_VERTICES} vertices"));
                    }
                    total_vertices = total_vertices
                        .checked_add(pos_count)
                        .filter(|&n| n <= MAX_VERTICES)
                        .ok_or_else(|| format!("the model has over {MAX_VERTICES} vertices"))?;
                    let idx_count = match primitive.indices() {
                        Some(idx_accessor) => {
                            let count = idx_accessor.count();
                            if count > MAX_INDICES {
                                return Err(format!("the model has over {MAX_TRIANGLES} triangles"));
                            }
                            count
                        }
                        None => {
                            if model.triangles.len().saturating_add(pos_count / 3) > MAX_TRIANGLES {
                                return Err(format!("the model has over {MAX_TRIANGLES} triangles"));
                            }
                            pos_count
                        }
                    };
                    total_indices = total_indices
                        .checked_add(idx_count)
                        .filter(|&n| n <= MAX_INDICES)
                        .ok_or_else(|| format!("the model has over {MAX_TRIANGLES} triangles"))?;

                    let normals_ok = primitive.get(&Semantic::Normals).is_some_and(|a| {
                        a.dimensions() == Dimensions::Vec3
                            && a.data_type() == DataType::F32
                            && a.count() >= pos_count
                            && a.count() <= MAX_VERTICES
                    });
                    let uvs_ok = primitive.get(&Semantic::TexCoords(0)).is_some_and(|a| {
                        a.dimensions() == Dimensions::Vec2
                            && [DataType::F32, DataType::U8, DataType::U16].contains(&a.data_type())
                            && a.count() >= pos_count
                            && a.count() <= MAX_VERTICES
                    });
                    let reader = primitive.reader(|b| buffers.get(b.index()).map(|d| &d.0[..]));
                    let Some(positions) = reader.read_positions() else {
                        continue;
                    };
                    let positions: Vec<V3> = positions
                        .take(pos_count)
                        .map(|p| transform_point(&world, p))
                        .collect();
                    let normals: Option<Vec<V3>> = normals_ok
                        .then(|| reader.read_normals())
                        .flatten()
                        .map(|n| {
                            n.take(positions.len())
                                .map(|n| transform_normal(&world, n))
                                .collect::<Vec<_>>()
                        })
                        .filter(|n| n.len() >= positions.len());
                    let uvs: Option<Vec<[f32; 2]>> = uvs_ok
                        .then(|| reader.read_tex_coords(0))
                        .flatten()
                        .map(|t| t.into_f32().take(positions.len()).collect::<Vec<_>>())
                        .filter(|t| t.len() >= positions.len());
                    let indices: Vec<usize> = match reader.read_indices() {
                        Some(indices) => {
                            indices.into_u32().take(idx_count).map(|i| i as usize).collect()
                        }
                        None => (0..positions.len()).collect(),
                    };
                    let material = primitive.material().index().unwrap_or(default_material);
                    for tri in indices.chunks_exact(3) {
                        if tri.iter().any(|&i| i >= positions.len()) {
                            continue;
                        }
                        if model.triangles.len() >= MAX_TRIANGLES {
                            return Err(format!("the model has over {MAX_TRIANGLES} triangles"));
                        }
                        let pick = |list: &[V3]| [list[tri[0]], list[tri[1]], list[tri[2]]];
                        let p = pick(&positions);
                        for v in &p {
                            for (axis, value) in v.iter().enumerate() {
                                model.bounds.0[axis] = model.bounds.0[axis].min(*value);
                                model.bounds.1[axis] = model.bounds.1[axis].max(*value);
                            }
                        }
                        model.triangles.push(Triangle {
                            positions: p,
                            normals: normals.as_deref().map(pick),
                            uvs: uvs.as_ref().map(|uv| [uv[tri[0]], uv[tri[1]], uv[tri[2]]]),
                            material,
                        });
                    }
                }
            }
            for child in node.children() {
                if stack.len() >= MAX_NODE_VISITS {
                    return Err("the model's node tree is too large (or loops)".into());
                }
                stack.push((child, world));
            }
        }
        if model.triangles.is_empty() {
            return Err("the model has no triangle meshes".into());
        }
        Ok(model)
    }
}

pub(crate) fn parse_shared(bytes: &[u8]) -> Result<Arc<Model>, String> {
    Model::parse(bytes).map(Arc::new)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) fn triangle_glb() -> Vec<u8> {
        let positions: [f32; 9] = [0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0];
        let bin: Vec<u8> = positions.iter().flat_map(|f| f.to_le_bytes()).collect();
        let json = format!(
            r#"{{"asset":{{"version":"2.0"}},"scene":0,"scenes":[{{"nodes":[0]}}],
            "nodes":[{{"mesh":0,"translation":[0,2,0],"scale":[2,2,2]}}],
            "meshes":[{{"primitives":[{{"attributes":{{"POSITION":0}},"material":0}}]}}],
            "materials":[{{"doubleSided":true,"pbrMetallicRoughness":{{"baseColorFactor":[1,0,0,1],"metallicFactor":0.5,"roughnessFactor":0.25}}}}],
            "accessors":[{{"bufferView":0,"componentType":5126,"count":3,"type":"VEC3","min":[0,0,0],"max":[1,1,0]}}],
            "bufferViews":[{{"buffer":0,"byteLength":{len}}}],
            "buffers":[{{"byteLength":{len}}}]}}"#,
            len = bin.len()
        );
        glb(&json, &bin)
    }

    fn glb(json: &str, bin: &[u8]) -> Vec<u8> {
        let mut json = json.as_bytes().to_vec();
        while !json.len().is_multiple_of(4) {
            json.push(b' ');
        }
        let total = 12 + 8 + json.len() + 8 + bin.len();
        let mut glb = Vec::with_capacity(total);
        glb.extend_from_slice(b"glTF");
        glb.extend_from_slice(&2u32.to_le_bytes());
        glb.extend_from_slice(&(total as u32).to_le_bytes());
        glb.extend_from_slice(&(json.len() as u32).to_le_bytes());
        glb.extend_from_slice(b"JSON");
        glb.extend_from_slice(&json);
        glb.extend_from_slice(&(bin.len() as u32).to_le_bytes());
        glb.extend_from_slice(b"BIN\0");
        glb.extend_from_slice(bin);
        glb
    }

    fn triangle_with(extra: &[u8], rest: &str) -> Vec<u8> {
        let positions: [f32; 9] = [0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0];
        let mut bin: Vec<u8> = positions.iter().flat_map(|f| f.to_le_bytes()).collect();
        bin.extend_from_slice(extra);
        while !bin.len().is_multiple_of(4) {
            bin.push(0);
        }
        let json = format!(
            r#"{{"asset":{{"version":"2.0"}},"scene":0,"scenes":[{{"nodes":[0]}}],
            "buffers":[{{"byteLength":{len}}}],{rest}}}"#,
            len = bin.len()
        );
        glb(&json, &bin)
    }

    #[test]
    fn looping_node_trees_are_refused_not_walked_forever() {
        for children in ["[0]", "[0,0,0,0]"] {
            let json = format!(
                r#"{{"asset":{{"version":"2.0"}},"scene":0,"scenes":[{{"nodes":[0]}}],"nodes":[{{"children":{children}}}]}}"#
            );
            let error = Model::parse(&glb(&json, &[])).unwrap_err();
            assert!(error.contains("loops"), "{error}");
        }
    }

    #[test]
    fn attributes_shorter_than_the_positions_are_dropped() {
        let normal: Vec<u8> = [0.0f32, 0.0, 1.0]
            .iter()
            .flat_map(|f| f.to_le_bytes())
            .collect();
        let model = Model::parse(&triangle_with(
            &normal,
            r#""nodes":[{"mesh":0}],
            "meshes":[{"primitives":[{"attributes":{"POSITION":0,"NORMAL":1}}]}],
            "accessors":[{"bufferView":0,"componentType":5126,"count":3,"type":"VEC3","min":[0,0,0],"max":[1,1,0]},
                         {"bufferView":1,"componentType":5126,"count":1,"type":"VEC3"}],
            "bufferViews":[{"buffer":0,"byteLength":36},{"buffer":0,"byteOffset":36,"byteLength":12}]"#,
        ))
        .unwrap();
        assert!(model.triangles[0].normals.is_none());
    }

    #[test]
    fn attributes_of_the_wrong_shape_are_skipped_not_read() {
        let model = Model::parse(&triangle_with(
            &[],
            r#""nodes":[{"mesh":0}],
            "meshes":[{"primitives":[{"attributes":{"POSITION":0,"TEXCOORD_0":0}}]}],
            "accessors":[{"bufferView":0,"componentType":5126,"count":3,"type":"VEC3","min":[0,0,0],"max":[1,1,0]}],
            "bufferViews":[{"buffer":0,"byteLength":36}]"#,
        ))
        .unwrap();
        assert!(model.triangles[0].uvs.is_none());
    }

    #[test]
    fn embedded_images_stay_encoded_and_are_size_checked_when_drawn() {
        let mut png = Vec::new();
        ::image::RgbaImage::new(20_000, 1)
            .write_to(
                &mut std::io::Cursor::new(&mut png),
                ::image::ImageFormat::Png,
            )
            .unwrap();
        let rest = format!(
            r#""nodes":[{{"mesh":0}}],
            "meshes":[{{"primitives":[{{"attributes":{{"POSITION":0}},"material":0}}]}}],
            "materials":[{{"pbrMetallicRoughness":{{"baseColorTexture":{{"index":0}}}}}}],
            "textures":[{{"source":0}}],
            "images":[{{"bufferView":1,"mimeType":"image/png"}}],
            "accessors":[{{"bufferView":0,"componentType":5126,"count":3,"type":"VEC3","min":[0,0,0],"max":[1,1,0]}}],
            "bufferViews":[{{"buffer":0,"byteLength":36}},{{"buffer":0,"byteOffset":36,"byteLength":{len}}}]"#,
            len = png.len()
        );
        let model = Model::parse(&triangle_with(&png, &rest)).unwrap();
        let TextureData::Encoded(bytes) = &model.images[0] else {
            panic!("decoded eagerly")
        };
        assert_eq!(bytes.len(), png.len());
        let error = crate::image::decode_texture(&model.images[0]).unwrap_err();
        assert!(error.contains("20000x1"), "{error}");
    }

    #[test]
    fn a_glb_parses_into_world_space_triangles_with_materials() {
        let model = Model::parse(&triangle_glb()).unwrap();
        assert_eq!(model.triangles.len(), 1);
        let tri = model.triangles[0];
        assert_eq!(
            tri.positions,
            [[0.0, 2.0, 0.0], [2.0, 2.0, 0.0], [0.0, 4.0, 0.0]]
        );
        assert_eq!(model.bounds, ([0.0, 2.0, 0.0], [2.0, 4.0, 0.0]));
        let material = &model.materials[tri.material];
        assert_eq!(material.rgb, 0xff0000);
        assert!(material.double_sided);
        assert_eq!(material.material.metalness, 0.5);
        assert_eq!(material.material.roughness, 0.25);
    }

    #[test]
    fn garbage_is_an_error_not_a_panic() {
        assert!(Model::parse(b"not a model").is_err());
        assert!(Model::parse(b"glTF\x02\0\0\0\x0c\0\0\0").is_err());
    }

    #[test]
    fn sparse_position_and_index_accessors_exceeding_caps_fail_without_oom() {
        let sparse_pos = r#"{"asset":{"version":"2.0"},"scene":0,"scenes":[{"nodes":[0]}],
            "nodes":[{"mesh":0}],
            "meshes":[{"primitives":[{"attributes":{"POSITION":0}}]}],
            "accessors":[{
                "componentType":5126,"count":100000000,"type":"VEC3",
                "min":[0,0,0],"max":[1,1,1],
                "sparse":{
                    "count":1,
                    "indices":{"bufferView":0,"componentType":5125},
                    "values":{"bufferView":1}
                }
            }],
            "bufferViews":[
                {"buffer":0,"byteOffset":0,"byteLength":4},
                {"buffer":0,"byteOffset":4,"byteLength":12}
            ],
            "buffers":[{"byteLength":16}]}"#;
        let sparse_bin = [0u8; 16];
        let err = Model::parse(&glb(sparse_pos, &sparse_bin)).unwrap_err();
        assert!(err.contains("vertices"), "{err}");

        let sparse_idx = r#"{"asset":{"version":"2.0"},"scene":0,"scenes":[{"nodes":[0]}],
            "nodes":[{"mesh":0}],
            "meshes":[{"primitives":[{"attributes":{"POSITION":0},"indices":1}]}],
            "accessors":[
                {"bufferView":0,"componentType":5126,"count":3,"type":"VEC3","min":[0,0,0],"max":[1,1,0]},
                {
                    "componentType":5125,"count":100000000,"type":"SCALAR",
                    "sparse":{
                        "count":1,
                        "indices":{"bufferView":1,"componentType":5125},
                        "values":{"bufferView":1}
                    }
                }
            ],
            "bufferViews":[
                {"buffer":0,"byteOffset":0,"byteLength":36},
                {"buffer":0,"byteOffset":36,"byteLength":4}
            ],
            "buffers":[{"byteLength":40}]}"#;
        let positions: [f32; 9] = [0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0];
        let mut bin: Vec<u8> = positions.iter().flat_map(|f| f.to_le_bytes()).collect();
        bin.extend_from_slice(&0u32.to_le_bytes());
        let err = Model::parse(&glb(sparse_idx, &bin)).unwrap_err();
        assert!(err.contains("triangles"), "{err}");
    }

    #[test]
    fn duplicate_image_views_are_deduplicated_and_image_count_is_capped() {
        let mut png = Vec::new();
        ::image::RgbaImage::new(2, 2)
            .write_to(
                &mut std::io::Cursor::new(&mut png),
                ::image::ImageFormat::Png,
            )
            .unwrap();
        let repeated_images: Vec<String> = (0..10)
            .map(|_| r#"{"bufferView":1,"mimeType":"image/png"}"#.to_owned())
            .collect();
        let rest = format!(
            r#""nodes":[{{"mesh":0}}],
            "meshes":[{{"primitives":[{{"attributes":{{"POSITION":0}}}}]}}],
            "images":[{imgs}],
            "accessors":[{{"bufferView":0,"componentType":5126,"count":3,"type":"VEC3","min":[0,0,0],"max":[1,1,0]}}],
            "bufferViews":[{{"buffer":0,"byteLength":36}},{{"buffer":0,"byteOffset":36,"byteLength":{len}}}]"#,
            imgs = repeated_images.join(","),
            len = png.len()
        );
        let model = Model::parse(&triangle_with(&png, &rest)).unwrap();
        assert_eq!(model.images.len(), 10);
        let TextureData::Encoded(first) = &model.images[0] else {
            panic!("expected encoded")
        };
        let TextureData::Encoded(second) = &model.images[1] else {
            panic!("expected encoded")
        };
        assert!(Arc::ptr_eq(first, second), "shared bufferView must share Arc");

        let too_many: Vec<String> = (0..=MAX_IMAGES)
            .map(|_| r#"{"bufferView":1,"mimeType":"image/png"}"#.to_owned())
            .collect();
        let rest_many = format!(
            r#""nodes":[{{"mesh":0}}],
            "meshes":[{{"primitives":[{{"attributes":{{"POSITION":0}}}}]}}],
            "images":[{imgs}],
            "accessors":[{{"bufferView":0,"componentType":5126,"count":3,"type":"VEC3","min":[0,0,0],"max":[1,1,0]}}],
            "bufferViews":[{{"buffer":0,"byteLength":36}},{{"buffer":0,"byteOffset":36,"byteLength":{len}}}]"#,
            imgs = too_many.join(","),
            len = png.len()
        );
        let err = Model::parse(&triangle_with(&png, &rest_many)).unwrap_err();
        assert!(err.contains("images"), "{err}");
    }
}
