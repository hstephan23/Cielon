pub const MAX_INPUTS: usize = 16;
pub const MAX_SHADER_BYTES: usize = 64 * 1024;
pub const MAX_BUFFERS: usize = 4;
pub const MAX_TEXTURES: usize = 4;
pub const MAX_DEFINES: usize = 32;
const MAX_MACRO_EXPANSION: usize = 4096;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Blend {
    Alpha,
    #[default]
    Light,
    Opaque,
}

impl Blend {
    pub fn parse(name: &str) -> Option<Self> {
        Some(match name {
            "alpha" => Self::Alpha,
            "light" | "add" | "additive" => Self::Light,
            "opaque" => Self::Opaque,
            _ => return None,
        })
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
#[repr(C)]
pub struct ShaderUniforms {
    pub resolution: [f32; 4],
    pub mouse: [f32; 4],
    pub camera: [f32; 4],
    pub time: [f32; 4],
    pub inputs: [[f32; 4]; MAX_INPUTS / 4],
    pub channels: [[f32; 4]; 4],
}

impl ShaderUniforms {
    pub fn as_bytes(&self) -> &[u8] {
        unsafe {
            std::slice::from_raw_parts(
                (self as *const Self).cast::<u8>(),
                std::mem::size_of::<Self>(),
            )
        }
    }
}

pub fn program(code: &str, inputs: &[String]) -> (String, usize) {
    let mut header = String::from(
        "#version 450\n\
         layout(set = 0, binding = 0) uniform CielonShader {\n\
         \x20   vec4 cielon_resolution;\n\
         \x20   vec4 iMouse;\n\
         \x20   vec4 iCamera;\n\
         \x20   vec4 cielon_time;\n\
         \x20   vec4 cielon_inputs[4];\n\
         \x20   vec4 iChannelResolution[4];\n\
         };\n\
         layout(set = 0, binding = 1) uniform texture2D cielon_channel0;\n\
         layout(set = 0, binding = 2) uniform texture2D cielon_channel1;\n\
         layout(set = 0, binding = 3) uniform texture2D cielon_channel2;\n\
         layout(set = 0, binding = 4) uniform texture2D cielon_channel3;\n\
         layout(set = 0, binding = 5) uniform texture2D cielon_noise;\n\
         layout(set = 0, binding = 6) uniform sampler cielon_clamp;\n\
         layout(set = 0, binding = 7) uniform sampler cielon_repeat;\n\
         layout(set = 0, binding = 8) uniform texture2D cielon_texture0;\n\
         layout(set = 0, binding = 9) uniform texture2D cielon_texture1;\n\
         layout(set = 0, binding = 10) uniform texture2D cielon_texture2;\n\
         layout(set = 0, binding = 11) uniform texture2D cielon_texture3;\n\
         layout(location = 0) out vec4 cielon_color;\n\
         #define iChannel0 sampler2D(cielon_channel0, cielon_clamp)\n\
         #define iChannel1 sampler2D(cielon_channel1, cielon_clamp)\n\
         #define iChannel2 sampler2D(cielon_channel2, cielon_clamp)\n\
         #define iChannel3 sampler2D(cielon_channel3, cielon_clamp)\n\
         #define iNoise sampler2D(cielon_noise, cielon_repeat)\n\
         #define iTexture0 sampler2D(cielon_texture0, cielon_repeat)\n\
         #define iTexture1 sampler2D(cielon_texture1, cielon_repeat)\n\
         #define iTexture2 sampler2D(cielon_texture2, cielon_repeat)\n\
         #define iTexture3 sampler2D(cielon_texture3, cielon_repeat)\n\
         #define iResolution (cielon_resolution.xyz)\n\
         #define iTime (cielon_time.x)\n\
         #define iTimeDelta (cielon_time.y)\n\
         #define iFrame (int(cielon_time.z))\n",
    );
    for (i, name) in inputs.iter().enumerate().take(MAX_INPUTS) {
        let lane = ["x", "y", "z", "w"][i % 4];
        header.push_str(&format!(
            "#define {name} (cielon_inputs[{}].{lane})\n",
            i / 4
        ));
    }
    let lines = header.lines().count();
    let body: String = code
        .lines()
        .map(|line| {
            if line.trim_start().starts_with("precision ") {
                ""
            } else {
                line
            }
        })
        .collect::<Vec<_>>()
        .join("\n");
    let program = format!(
        "{header}{body}\n\
         void main() {{\n\
         \x20   vec4 color = vec4(0.0, 0.0, 0.0, 1.0);\n\
         \x20   mainImage(color, gl_FragCoord.xy);\n\
         \x20   cielon_color = color;\n\
         }}\n"
    );
    (program, lines)
}

pub fn valid_input_name(name: &str) -> bool {
    let mut chars = name.chars();
    let starts = chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_');
    starts
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
        && !name.starts_with("gl_")
        && !name.starts_with("cielon_")
        && !name.starts_with("zeron_")
        && !matches!(
            name,
            "iResolution"
                | "iTime"
                | "iTimeDelta"
                | "iFrame"
                | "iMouse"
                | "iCamera"
                | "iChannel0"
                | "iChannel1"
                | "iChannel2"
                | "iChannel3"
                | "iChannelResolution"
                | "iNoise"
                | "iTexture0"
                | "iTexture1"
                | "iTexture2"
                | "iTexture3"
                | "main"
        )
}

fn strip_comments(code: &str) -> String {
    let mut out = String::with_capacity(code.len());
    let mut chars = code.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '/' && chars.peek() == Some(&'/') {
            chars.next();
            for next in chars.by_ref() {
                if next == '\n' {
                    out.push('\n');
                    break;
                }
            }
        } else if c == '/' && chars.peek() == Some(&'*') {
            chars.next();
            out.push(' ');
            while let Some(next) = chars.next() {
                if next == '\n' {
                    out.push('\n');
                } else if next == '*' && chars.peek() == Some(&'/') {
                    chars.next();
                    break;
                }
            }
        } else {
            out.push(c);
        }
    }
    out
}

fn check_preprocessor(code: &str) -> Result<(), String> {
    let stripped = strip_comments(code);
    let mut logical_lines = Vec::new();
    let mut current = String::new();
    for raw_line in stripped.split('\n') {
        let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        if let Some(prefix) = line.strip_suffix('\\') {
            current.push_str(prefix);
        } else {
            current.push_str(line);
            logical_lines.push(std::mem::take(&mut current));
        }
    }
    if !current.is_empty() {
        logical_lines.push(current);
    }

    let mut defines = 0usize;
    let mut weights: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    for line in &logical_lines {
        let trimmed = line.trim_start();
        let Some(after_hash) = trimmed.strip_prefix('#') else {
            continue;
        };
        let directive = after_hash.trim_start();
        let Some(rest) = directive.strip_prefix("define") else {
            continue;
        };
        if rest
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphanumeric() || c == '_')
        {
            continue;
        }
        defines += 1;
        if defines > MAX_DEFINES {
            return Err(format!("a shader has at most {MAX_DEFINES} #define directives"));
        }
        let rest = rest.trim_start();
        let name_end = rest
            .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
            .unwrap_or(rest.len());
        let name = &rest[..name_end];
        if name.is_empty() {
            continue;
        }
        let mut body = &rest[name_end..];
        if body.starts_with('(') {
            if let Some(close) = body.find(')') {
                body = &body[close + 1..];
            } else {
                body = "";
            }
        }
        let mut weight = 0usize;
        let bytes = body.as_bytes();
        let mut i = 0;
        while i < bytes.len() {
            if bytes[i].is_ascii_alphabetic() || bytes[i] == b'_' {
                let start = i;
                i += 1;
                while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                    i += 1;
                }
                let ident = &body[start..i];
                let w = weights.get(ident).copied().unwrap_or(1);
                weight = weight.saturating_add(w);
            } else {
                i += 1;
            }
            if weight > MAX_MACRO_EXPANSION {
                return Err("shader #define macro expansion is too deep or complex".into());
            }
        }
        weights.insert(name.to_owned(), weight.max(1));
    }
    Ok(())
}

pub fn validate(code: &str, inputs: &[String]) -> Result<(), String> {
    if code.len() > MAX_SHADER_BYTES {
        return Err(format!("a shader is at most {MAX_SHADER_BYTES} bytes"));
    }
    check_preprocessor(code)?;
    if !code.contains("mainImage") {
        return Err(
            "a shader defines void mainImage(out vec4 fragColor, in vec2 fragCoord)".into(),
        );
    }
    let (source, offset) = program(code, inputs);
    let module = naga::front::glsl::Frontend::default()
        .parse(
            &naga::front::glsl::Options::from(naga::ShaderStage::Fragment),
            &source,
        )
        .map_err(|errors| describe(&errors.errors, &source, offset))?;
    naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::all(),
    )
    .validate(&module)
    .map_err(|error| format!("shader: {}", error.into_inner()))?;
    Ok(())
}

fn describe(errors: &[naga::front::glsl::Error], source: &str, offset: usize) -> String {
    let Some(error) = errors.first() else {
        return "shader: failed to compile".into();
    };
    let line = error.meta.location(source).line_number as usize;
    if line > offset {
        format!("shader line {}: {}", line - offset, error.kind)
    } else {
        format!("shader: {}", error.kind)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RINGS: &str = "void mainImage(out vec4 fragColor, in vec2 fragCoord) {\n\
        vec2 uv = fragCoord / iResolution.xy;\n\
        float d = length(uv - 0.5);\n\
        fragColor = vec4(vec3(0.5 + 0.5 * sin(d * 40.0 - iTime * speed)), 1.0);\n\
    }";

    #[test]
    fn a_shadertoy_style_shader_compiles_with_named_inputs() {
        validate(RINGS, &["speed".into()]).unwrap();
    }

    #[test]
    fn errors_point_at_the_scripts_own_line() {
        let broken = "void mainImage(out vec4 fragColor, in vec2 fragCoord) {\n\
            vec2 uv = fragCoord / iResolution.xy;\n\
            fragColor = vec4(uv, nope, 1.0);\n\
        }";
        let error = validate(broken, &[]).unwrap_err();
        assert!(error.starts_with("shader line 3:"), "{error}");
        assert!(validate(RINGS, &[]).is_err());
    }

    #[test]
    fn passes_sample_channels_and_noise_as_on_shadertoy() {
        let code = "void mainImage(out vec4 fragColor, in vec2 fragCoord) {\n\
            vec2 uv = fragCoord / iResolution.xy;\n\
            vec4 last = texture(iChannel0, uv);\n\
            vec4 n = texture(iNoise, uv * 4.0);\n\
            vec4 exact = texelFetch(iChannel1, ivec2(fragCoord), 0);\n\
            fragColor = last * 0.98 + n * 0.02 + exact * iChannelResolution[1].x * 0.0;\n\
        }";
        validate(code, &[]).unwrap();
    }

    #[test]
    fn es_precision_lines_are_tolerated() {
        let code = format!("precision highp float;\n{RINGS}");
        validate(&code, &["speed".into()]).unwrap();
    }

    #[test]
    fn input_names_are_identifiers_that_shadow_nothing() {
        assert!(valid_input_name("speed"));
        assert!(valid_input_name("_k2"));
        assert!(!valid_input_name("2k"));
        assert!(!valid_input_name("iTime"));
        assert!(!valid_input_name("gl_Position"));
        assert!(!valid_input_name("cielon_x"));
        assert!(!valid_input_name("zeron_x"));
    }

    #[test]
    fn excessive_defines_and_macro_bombs_are_rejected() {
        let mut many = String::new();
        for i in 0..=MAX_DEFINES {
            many.push_str(&format!("#define K{i} {i}.0\n"));
        }
        many.push_str(RINGS);
        let err = validate(&many, &["speed".into()]).unwrap_err();
        assert!(err.contains("#define"), "{err}");

        let mut bomb = String::from("#define M0 (1.0 + 1.0)\n");
        for i in 1..=20 {
            bomb.push_str(&format!("#define M{i} (M{} + M{})\n", i - 1, i - 1));
        }
        bomb.push_str("void mainImage(out vec4 c, in vec2 p) { c = vec4(M20); }");
        let err = validate(&bomb, &[]).unwrap_err();
        assert!(err.contains("macro expansion"), "{err}");
    }
}
