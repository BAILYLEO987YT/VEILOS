//! What every shader of a stage can name without declaring it, as GLSL
//! source: parsed in front of the shader (gen.rs).

use alloc::string::String;

use super::Stage;

const DEPTH_RANGE: &str = "struct gl_DepthRangeParameters { float near; float far; float diff; }; uniform gl_DepthRangeParameters gl_DepthRange;\n";

/// The compatibility profile's uniforms.
const STATE: &str = "uniform mat4 gl_ModelViewMatrix, gl_ProjectionMatrix, gl_ModelViewProjectionMatrix, gl_TextureMatrix[8]; uniform mat3 gl_NormalMatrix;
uniform mat4 gl_ModelViewMatrixInverse, gl_ProjectionMatrixInverse, gl_ModelViewProjectionMatrixInverse, gl_TextureMatrixInverse[8];
uniform mat4 gl_ModelViewMatrixTranspose, gl_ProjectionMatrixTranspose, gl_ModelViewProjectionMatrixTranspose, gl_TextureMatrixTranspose[8];
uniform mat4 gl_ModelViewMatrixInverseTranspose, gl_ProjectionMatrixInverseTranspose, gl_ModelViewProjectionMatrixInverseTranspose, gl_TextureMatrixInverseTranspose[8];
uniform float gl_NormalScale; uniform vec4 gl_ClipPlane[8];
struct gl_PointParameters { float size; float sizeMin; float sizeMax; float fadeThresholdSize; float distanceConstantAttenuation; float distanceLinearAttenuation; float distanceQuadraticAttenuation; };
uniform gl_PointParameters gl_Point;
struct gl_MaterialParameters { vec4 emission; vec4 ambient; vec4 diffuse; vec4 specular; float shininess; };
uniform gl_MaterialParameters gl_FrontMaterial; uniform gl_MaterialParameters gl_BackMaterial;
struct gl_LightSourceParameters { vec4 ambient; vec4 diffuse; vec4 specular; vec4 position; vec4 halfVector; vec3 spotDirection; float spotExponent; float spotCutoff; float spotCosCutoff; float constantAttenuation; float linearAttenuation; float quadraticAttenuation; };
uniform gl_LightSourceParameters gl_LightSource[8];
struct gl_LightModelParameters { vec4 ambient; }; uniform gl_LightModelParameters gl_LightModel;
struct gl_LightModelProducts { vec4 sceneColor; }; uniform gl_LightModelProducts gl_FrontLightModelProduct; uniform gl_LightModelProducts gl_BackLightModelProduct;
struct gl_LightProducts { vec4 ambient; vec4 diffuse; vec4 specular; }; uniform gl_LightProducts gl_FrontLightProduct[8]; uniform gl_LightProducts gl_BackLightProduct[8];
uniform vec4 gl_TextureEnvColor[8], gl_EyePlaneS[8], gl_EyePlaneT[8], gl_EyePlaneR[8], gl_EyePlaneQ[8], gl_ObjectPlaneS[8], gl_ObjectPlaneT[8], gl_ObjectPlaneR[8], gl_ObjectPlaneQ[8];
struct gl_FogParameters { vec4 color; float density; float start; float end; float scale; }; uniform gl_FogParameters gl_Fog;
";

/// The limits GL reports (caps.rs), as constants.
const LIMITS: &str = "const int gl_MaxVertexAttribs = 16, gl_MaxVertexUniformComponents = 4096, gl_MaxVaryingFloats = 64, gl_MaxVertexTextureImageUnits = 16,
gl_MaxCombinedTextureImageUnits = 48, gl_MaxTextureImageUnits = 16, gl_MaxFragmentUniformComponents = 4096, gl_MaxDrawBuffers = 8;\n";
const LIMITS_COMPAT: &str = "const int gl_MaxLights = 8, gl_MaxClipPlanes = 8, gl_MaxTextureUnits = 8, gl_MaxTextureCoords = 8;\n";
const LIMITS_130: &str = "const int gl_MaxClipDistances = 8, gl_MaxVaryingComponents = 64;\nconst int gl_MinProgramTexelOffset = -8, gl_MaxProgramTexelOffset = 7;\n";
const LIMITS_150: &str = "const int gl_MaxVertexOutputComponents = 64, gl_MaxGeometryInputComponents = 64, gl_MaxGeometryOutputComponents = 128, gl_MaxFragmentInputComponents = 128,
gl_MaxGeometryTextureImageUnits = 16, gl_MaxGeometryOutputVertices = 256, gl_MaxGeometryTotalOutputComponents = 1024, gl_MaxGeometryUniformComponents = 4096, gl_MaxGeometryVaryingComponents = 64;\n";

const ATTRIBS: &str = "attribute vec4 gl_Vertex; attribute vec3 gl_Normal; attribute vec4 gl_Color, gl_SecondaryColor;
attribute vec4 gl_MultiTexCoord0, gl_MultiTexCoord1, gl_MultiTexCoord2, gl_MultiTexCoord3, gl_MultiTexCoord4, gl_MultiTexCoord5, gl_MultiTexCoord6, gl_MultiTexCoord7;
attribute float gl_FogCoord;\n";
const OUT_COMPAT: &str = "varying vec4 gl_FrontColor, gl_BackColor, gl_FrontSecondaryColor, gl_BackSecondaryColor, gl_TexCoord[8]; varying float gl_FogFragCoord;\n";

/// The source for `stage` of a shader of `version`.
pub fn source(stage: Stage, version: u32, compat: bool) -> String {
    let mut s = String::from(LIMITS);
    s += DEPTH_RANGE;
    if version >= 130 {
        s += LIMITS_130;
    }
    if version >= 150 {
        s += LIMITS_150;
    }
    if compat {
        s += STATE;
        s += LIMITS_COMPAT;
    }
    let outs = |s: &mut String| {
        *s += "out vec4 gl_Position; out float gl_PointSize;\n";
        if version >= 130 {
            *s += "out float gl_ClipDistance[8];\n";
        }
        if compat {
            *s += "out vec4 gl_ClipVertex;\n";
            *s += &OUT_COMPAT.replace("varying", "out");
        }
    };
    match stage {
        Stage::Vertex => {
            if compat {
                s += ATTRIBS;
            }
            if version >= 130 {
                s += "in int gl_VertexID;\n";
            }
            s += if version >= 140 { "in int gl_InstanceID;\n" } else { "in int gl_InstanceIDARB;\n" };
            outs(&mut s);
        }
        Stage::Geometry => {
            s += "in gl_PerVertex { vec4 gl_Position; float gl_PointSize; float gl_ClipDistance[8];";
            if compat {
                s += " vec4 gl_ClipVertex; vec4 gl_FrontColor; vec4 gl_BackColor; vec4 gl_FrontSecondaryColor; vec4 gl_BackSecondaryColor; vec4 gl_TexCoord[8]; float gl_FogFragCoord;";
            }
            s += " } gl_in[];\nin int gl_PrimitiveIDIn; out int gl_PrimitiveID; out int gl_Layer;\n";
            outs(&mut s);
        }
        Stage::Fragment => {
            s += "in vec4 gl_FragCoord; in bool gl_FrontFacing;\n";
            if version >= 120 {
                s += "in vec2 gl_PointCoord;\n";
            }
            if version >= 130 {
                s += "in float gl_ClipDistance[8];\n";
            }
            if version >= 150 {
                s += "flat in int gl_PrimitiveID;\n";
            }
            if compat {
                s += "in vec4 gl_Color, gl_SecondaryColor, gl_TexCoord[8]; in float gl_FogFragCoord;\n";
            }
            s += "out vec4 gl_FragColor; out vec4 gl_FragData[8]; out float gl_FragDepth;\n";
        }
    }
    s
}
