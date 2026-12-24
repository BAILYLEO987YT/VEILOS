/* G6 test: OpenGL 3.2 and 3.3 core profile: geometry shaders, layered
 * drawing, multisample textures, sampler objects, swizzles, instanced
 * arrays, blending with two sources, packed attributes, provoking vertices,
 * depth clamping, sync objects, timers. See glt.h. */
#include "glt.h"

#define HEAD "#version 330 core\n"
#define F(t, n) static t n;
#define ALL \
F(PFNGLCREATESHADERPROC, glCreateShader) F(PFNGLSHADERSOURCEPROC, glShaderSource) F(PFNGLCOMPILESHADERPROC, glCompileShader) F(PFNGLGETSHADERIVPROC, glGetShaderiv) \
F(PFNGLGETSHADERINFOLOGPROC, glGetShaderInfoLog) F(PFNGLCREATEPROGRAMPROC, glCreateProgram) F(PFNGLATTACHSHADERPROC, glAttachShader) F(PFNGLLINKPROGRAMPROC, glLinkProgram) \
F(PFNGLGETPROGRAMIVPROC, glGetProgramiv) F(PFNGLGETPROGRAMINFOLOGPROC, glGetProgramInfoLog) F(PFNGLUSEPROGRAMPROC, glUseProgram) \
F(PFNGLGETUNIFORMLOCATIONPROC, glGetUniformLocation) F(PFNGLUNIFORM1FPROC, glUniform1f) F(PFNGLUNIFORM1IPROC, glUniform1i) F(PFNGLUNIFORM2FPROC, glUniform2f) \
F(PFNGLUNIFORM4FPROC, glUniform4f) F(PFNGLUNIFORM4FVPROC, glUniform4fv) F(PFNGLUNIFORMMATRIX4FVPROC, glUniformMatrix4fv) F(PFNGLUNIFORM1UIPROC, glUniform1ui) \
F(PFNGLGETATTRIBLOCATIONPROC, glGetAttribLocation) F(PFNGLVERTEXATTRIBPOINTERPROC, glVertexAttribPointer) F(PFNGLVERTEXATTRIBIPOINTERPROC, glVertexAttribIPointer) \
F(PFNGLENABLEVERTEXATTRIBARRAYPROC, glEnableVertexAttribArray) F(PFNGLDISABLEVERTEXATTRIBARRAYPROC, glDisableVertexAttribArray) F(PFNGLGENBUFFERSPROC, glGenBuffers) \
F(PFNGLBINDBUFFERPROC, glBindBuffer) F(PFNGLBUFFERDATAPROC, glBufferData) F(PFNGLBUFFERSUBDATAPROC, glBufferSubData) F(PFNGLMAPBUFFERRANGEPROC, glMapBufferRange) \
F(PFNGLUNMAPBUFFERPROC, glUnmapBuffer) F(PFNGLDELETEBUFFERSPROC, glDeleteBuffers) F(PFNGLCOPYBUFFERSUBDATAPROC, glCopyBufferSubData) \
F(PFNGLBINDBUFFERBASEPROC, glBindBufferBase) F(PFNGLBINDBUFFERRANGEPROC, glBindBufferRange) F(PFNGLGETBUFFERSUBDATAPROC, glGetBufferSubData) \
F(PFNGLACTIVETEXTUREPROC, glActiveTexture) F(PFNGLTEXIMAGE3DPROC, glTexImage3D) F(PFNGLTEXSUBIMAGE3DPROC, glTexSubImage3D) F(PFNGLGENVERTEXARRAYSPROC, glGenVertexArrays) \
F(PFNGLBINDVERTEXARRAYPROC, glBindVertexArray) F(PFNGLGENFRAMEBUFFERSPROC, glGenFramebuffers) F(PFNGLBINDFRAMEBUFFERPROC, glBindFramebuffer) \
F(PFNGLFRAMEBUFFERTEXTURE2DPROC, glFramebufferTexture2D) F(PFNGLFRAMEBUFFERRENDERBUFFERPROC, glFramebufferRenderbuffer) \
F(PFNGLFRAMEBUFFERTEXTURELAYERPROC, glFramebufferTextureLayer) F(PFNGLCHECKFRAMEBUFFERSTATUSPROC, glCheckFramebufferStatus) F(PFNGLGENRENDERBUFFERSPROC, glGenRenderbuffers) \
F(PFNGLBINDRENDERBUFFERPROC, glBindRenderbuffer) F(PFNGLRENDERBUFFERSTORAGEPROC, glRenderbufferStorage) \
F(PFNGLRENDERBUFFERSTORAGEMULTISAMPLEPROC, glRenderbufferStorageMultisample) F(PFNGLBLITFRAMEBUFFERPROC, glBlitFramebuffer) F(PFNGLDRAWBUFFERSPROC, glDrawBuffers) \
F(PFNGLCLEARBUFFERFVPROC, glClearBufferfv) F(PFNGLCLEARBUFFERIVPROC, glClearBufferiv) F(PFNGLCLEARBUFFERUIVPROC, glClearBufferuiv) F(PFNGLCLEARBUFFERFIPROC, glClearBufferfi) \
F(PFNGLGENERATEMIPMAPPROC, glGenerateMipmap) F(PFNGLTRANSFORMFEEDBACKVARYINGSPROC, glTransformFeedbackVaryings) F(PFNGLBEGINTRANSFORMFEEDBACKPROC, glBeginTransformFeedback) \
F(PFNGLENDTRANSFORMFEEDBACKPROC, glEndTransformFeedback) F(PFNGLGENQUERIESPROC, glGenQueries) F(PFNGLBEGINQUERYPROC, glBeginQuery) F(PFNGLENDQUERYPROC, glEndQuery) \
F(PFNGLGETQUERYOBJECTUIVPROC, glGetQueryObjectuiv) F(PFNGLBEGINCONDITIONALRENDERPROC, glBeginConditionalRender) F(PFNGLENDCONDITIONALRENDERPROC, glEndConditionalRender) \
F(PFNGLDRAWARRAYSINSTANCEDPROC, glDrawArraysInstanced) F(PFNGLDRAWELEMENTSINSTANCEDPROC, glDrawElementsInstanced) F(PFNGLPRIMITIVERESTARTINDEXPROC, glPrimitiveRestartIndex) \
F(PFNGLTEXBUFFERPROC, glTexBuffer) F(PFNGLGETUNIFORMBLOCKINDEXPROC, glGetUniformBlockIndex) F(PFNGLUNIFORMBLOCKBINDINGPROC, glUniformBlockBinding) \
F(PFNGLGETACTIVEUNIFORMBLOCKIVPROC, glGetActiveUniformBlockiv) F(PFNGLGETACTIVEUNIFORMSIVPROC, glGetActiveUniformsiv) F(PFNGLGETUNIFORMINDICESPROC, glGetUniformIndices) \
F(PFNGLGETSTRINGIPROC, glGetStringi) F(PFNGLBINDFRAGDATALOCATIONPROC, glBindFragDataLocation) F(PFNGLENABLEIPROC, glEnablei) F(PFNGLDISABLEIPROC, glDisablei) \
F(PFNGLCOLORMASKIPROC, glColorMaski) F(PFNGLGETINTEGERI_VPROC, glGetIntegeri_v) F(PFNGLTEXPARAMETERIIVPROC, glTexParameterIiv) \
F(PFNGLVERTEXATTRIBDIVISORPROC, glVertexAttribDivisor) F(PFNGLDRAWELEMENTSBASEVERTEXPROC, glDrawElementsBaseVertex) F(PFNGLFRAMEBUFFERTEXTUREPROC, glFramebufferTexture) \
F(PFNGLTEXIMAGE2DMULTISAMPLEPROC, glTexImage2DMultisample) F(PFNGLGETMULTISAMPLEFVPROC, glGetMultisamplefv) F(PFNGLPROVOKINGVERTEXPROC, glProvokingVertex) \
F(PFNGLGENSAMPLERSPROC, glGenSamplers) F(PFNGLBINDSAMPLERPROC, glBindSampler) F(PFNGLSAMPLERPARAMETERIPROC, glSamplerParameteri) \
F(PFNGLSAMPLERPARAMETERFPROC, glSamplerParameterf) F(PFNGLSAMPLERPARAMETERFVPROC, glSamplerParameterfv) F(PFNGLBINDFRAGDATALOCATIONINDEXEDPROC, glBindFragDataLocationIndexed) \
F(PFNGLQUERYCOUNTERPROC, glQueryCounter) F(PFNGLGETQUERYOBJECTUI64VPROC, glGetQueryObjectui64v) F(PFNGLFENCESYNCPROC, glFenceSync) \
F(PFNGLCLIENTWAITSYNCPROC, glClientWaitSync) F(PFNGLDELETESYNCPROC, glDeleteSync) F(PFNGLVERTEXATTRIBP4UIPROC, glVertexAttribP4ui) \
F(PFNGLVERTEXATTRIB4FPROC, glVertexAttrib4f) F(PFNGLVERTEXATTRIB2FPROC, glVertexAttrib2f) F(PFNGLVERTEXATTRIBI1IPROC, glVertexAttribI1i) \
F(PFNGLGETINTEGER64VPROC, glGetInteger64v)
ALL
#undef F
#define F(t, n) n = (t)need(#n);

static GLuint shader(GLenum kind, const char *head, const char *src)
{
    GLuint s = glCreateShader(kind);
    const char *v[2];
    GLint ok;
    v[0] = head; v[1] = src;
    glShaderSource(s, 2, v, NULL);
    glCompileShader(s);
    glGetShaderiv(s, GL_COMPILE_STATUS, &ok);
    if (!ok) { char log[2000]; glGetShaderInfoLog(s, 2000, NULL, log); printf("compile: %s\n", log); }
    return s;
}
static GLuint link(GLuint p)
{
    GLint ok;
    glLinkProgram(p);
    glGetProgramiv(p, GL_LINK_STATUS, &ok);
    if (!ok) { char log[2000]; glGetProgramInfoLog(p, 2000, NULL, log); printf("link: %s\n", log); }
    return p;
}
static GLuint attach(const char *vs, const char *gs, const char *fs)
{
    GLuint p = glCreateProgram();
    glAttachShader(p, shader(GL_VERTEX_SHADER, HEAD, vs));
    if (gs) glAttachShader(p, shader(0x8DD9, HEAD, gs));
    if (fs) glAttachShader(p, shader(GL_FRAGMENT_SHADER, HEAD, fs));
    return p;
}
#define program(vs, fs) link(attach(vs, NULL, fs))
#define U(p, n) glGetUniformLocation(p, n)

/* A quad without any attribute: from gl_VertexID, within `r`. */
#define QUAD "uniform vec4 r; out vec2 uv; void main() { uv = vec2(gl_VertexID & 1, gl_VertexID >> 1); gl_Position = vec4(mix(r.xy, r.zw, uv), 0.0, 1.0); }\n"
static GLuint empty_vao;
static void quad(GLuint p, float x0, float y0, float x1, float y1)
{
    glUseProgram(p);
    glUniform4f(U(p, "r"), x0, y0, x1, y1);
    glBindVertexArray(empty_vao);
    glDrawArrays(GL_TRIANGLE_STRIP, 0, 4);
}
static GLuint buffer(GLenum target, const void *d, int n)
{
    GLuint b;
    glGenBuffers(1, &b);
    glBindBuffer(target, b);
    glBufferData(target, n, d, GL_STATIC_DRAW);
    return b;
}
static GLuint texture(GLenum target, GLenum filter)
{
    GLuint t;
    glGenTextures(1, &t);
    glBindTexture(target, t);
    glTexParameteri(target, GL_TEXTURE_MIN_FILTER, filter);
    glTexParameteri(target, GL_TEXTURE_MAG_FILTER, filter);
    glTexParameteri(target, GL_TEXTURE_WRAP_S, GL_CLAMP_TO_EDGE);
    glTexParameteri(target, GL_TEXTURE_WRAP_T, GL_CLAMP_TO_EDGE);
    return t;
}
static GLuint target2d(GLuint fbo, GLenum at, GLint ifmt, GLenum fmt, GLenum type, int size)
{
    GLuint t = texture(GL_TEXTURE_2D, GL_NEAREST);
    glTexImage2D(GL_TEXTURE_2D, 0, ifmt, size, size, 0, fmt, type, NULL);
    glBindFramebuffer(GL_FRAMEBUFFER, fbo);
    glFramebufferTexture2D(GL_FRAMEBUFFER, at, GL_TEXTURE_2D, t, 0);
    return t;
}
static void complete(const char *what)
{
    GLenum s = glCheckFramebufferStatus(GL_FRAMEBUFFER);
    if (s != GL_FRAMEBUFFER_COMPLETE) printf("%s: framebuffer 0x%x\n", what, s);
}
static void to_window(void)
{
    glBindFramebuffer(GL_FRAMEBUFFER, 0);
    glViewport(cur_x, cur_y, P, P);
}
static void begin(int n, int x, int y)
{
    static const GLenum off[] = { GL_DEPTH_TEST, GL_BLEND, GL_CULL_FACE, GL_STENCIL_TEST, 0x8F9D, 0x8DB9, 0x8642, 0x864F, 0x884F };
    int i;
    for (i = 0; i < (int)(sizeof off / sizeof *off); i++) glDisable(off[i]);
    glGetError();
    glBindFramebuffer(GL_FRAMEBUFFER, 0);
    glBlendFunc(GL_ONE, GL_ZERO);
    glColorMask(1, 1, 1, 1);
    glDepthFunc(GL_LESS);
    glActiveTexture(GL_TEXTURE0);
    glPointSize(1);
    glViewport(x, y, P, P);
    glScissor(x, y, P, P);
    glEnable(GL_SCISSOR_TEST);
    glClearColor(0.16f, 0.12f, 0.1f + n * 0.01f, 1);
    glClear(GL_COLOR_BUFFER_BIT | GL_DEPTH_BUFFER_BIT | GL_STENCIL_BUFFER_BIT);
    glDisable(GL_SCISSOR_TEST);
}
static void finish(unsigned char *out)
{
    glBindFramebuffer(GL_FRAMEBUFFER, 0);
    glPixelStorei(GL_PACK_ALIGNMENT, 1);
    glReadPixels(0, 0, W, H, GL_RGB, GL_UNSIGNED_BYTE, out);
}

#define PLAIN "in vec4 c; out vec4 o; void main() { o = c; }"

/* -----| the panels |----- */

static void p_geometry(void)
{
    static GLuint p;
    if (!p) p = link(attach(
        "out float a; void main() { a = float(gl_VertexID); gl_Position = vec4(-0.7 + 0.35 * float(gl_VertexID % 5), -0.6 + 0.4 * float(gl_VertexID / 5), 0.0, 1.0); }",
        "layout(points) in; layout(triangle_strip, max_vertices = 7) out; in float a[]; out vec4 c;\n"
        "void main() { vec2 p = gl_in[0].gl_Position.xy; float s = 0.05 + 0.01 * a[0]; for (int i = 0; i < 4; i++) { vec2 q = vec2(i & 1, i >> 1) * 2.0 - 1.0; gl_Position = vec4(p + q * s, 0.0, 1.0); c = vec4(q * 0.5 + 0.5, a[0] / 20.0, 1.0); EmitVertex(); } EndPrimitive();\n"
        " if (gl_PrimitiveIDIn % 3 == 0) { for (int i = 0; i < 3; i++) { gl_Position = vec4(p + vec2(i - 1, i == 1 ? 1.5 : 0.8) * s, 0.0, 1.0); c = vec4(1.0, 1.0, 0.3, 1.0); EmitVertex(); } EndPrimitive(); } }", PLAIN));
    glUseProgram(p);
    glBindVertexArray(empty_vao);
    glDrawArrays(GL_POINTS, 0, 20);
}
static void p_adjacency(void)
{
    static GLuint p, v;
    /* A fan of a mesh: silhouettes and normals from neighbours. */
    static const float pos[][3] = { { 0, 0, 0.5f }, { 0.7f, 0.1f, 0 }, { 0.3f, 0.7f, 0 }, { -0.4f, 0.6f, 0 }, { -0.75f, 0, 0 }, { -0.3f, -0.7f, 0 }, { 0.4f, -0.6f, 0 }, { 0.9f, 0.8f, -0.2f }, { -0.9f, 0.8f, -0.2f }, { -0.9f, -0.7f, -0.3f }, { 0.9f, -0.8f, -0.3f } };
    static const unsigned char ix[] = { 0, 6, 1, 7, 2, 3,  0, 1, 2, 8, 3, 4,  0, 2, 3, 8, 4, 5,  0, 3, 4, 9, 5, 6,  0, 4, 5, 9, 6, 1,  0, 5, 6, 10, 1, 2 };
    if (!p) {
        p = link(attach("layout(location = 0) in vec3 pos; void main() { gl_Position = vec4(pos, 1.0); }",
            "layout(triangles_adjacency) in; layout(triangle_strip, max_vertices = 15) out; out vec4 c;\n"
            "vec3 n(int a, int b, int d) { vec3 p = gl_in[a].gl_Position.xyz; return normalize(cross(gl_in[b].gl_Position.xyz - p, gl_in[d].gl_Position.xyz - p)); }\n"
            "void main() { vec3 m = n(0, 2, 4); for (int i = 0; i < 6; i += 2) { c = vec4(m * 0.5 + 0.5, 1.0); gl_Position = vec4(gl_in[i].gl_Position.xy, 0.0, 1.0); EmitVertex(); } EndPrimitive();\n"
            " for (int i = 0; i < 6; i += 2) { int j = (i + 2) % 6; float k = 1.0 - max(dot(m, n(i, i + 1, j)), 0.0); vec2 a = gl_in[i].gl_Position.xy, b = gl_in[j].gl_Position.xy, d = normalize(vec2(b.y - a.y, a.x - b.x)) * 0.05 * k; c = vec4(1.0, k, 0.0, 1.0);\n"
            " gl_Position = vec4(a, -0.1, 1.0); EmitVertex(); gl_Position = vec4(a - d, -0.1, 1.0); EmitVertex(); gl_Position = vec4(b, -0.1, 1.0); EmitVertex(); gl_Position = vec4(b - d, -0.1, 1.0); EmitVertex(); EndPrimitive(); } }", PLAIN));
        glGenVertexArrays(1, &v);
        glBindVertexArray(v);
        buffer(GL_ARRAY_BUFFER, pos, sizeof pos);
        buffer(GL_ELEMENT_ARRAY_BUFFER, ix, sizeof ix);
        glVertexAttribPointer(0, 3, GL_FLOAT, 0, 0, (void *)0);
        glEnableVertexAttribArray(0);
    }
    glUseProgram(p);
    glBindVertexArray(v);
    glDrawElements(GL_TRIANGLES_ADJACENCY, 36, GL_UNSIGNED_BYTE, (void *)0);
}
static void p_layers(void)
{
    static GLuint p, show, t, f;
    if (!p) {
        int i;
        p = link(attach("void main() { gl_Position = vec4(gl_VertexID == 1 ? 3.0 : -1.0, gl_VertexID == 2 ? 3.0 : -1.0, 0.0, 1.0); }",
            "layout(triangles) in; layout(triangle_strip, max_vertices = 18) out; out vec4 c; void main() { for (int f = 0; f < 6; f++) { gl_Layer = f; for (int i = 0; i < 3; i++) { gl_Position = gl_in[i].gl_Position; c = vec4(f & 1, (f >> 1) & 1, f >> 2, 1.0); EmitVertex(); } EndPrimitive(); } }",
            "in vec4 c; layout(location = 0) out vec4 o; void main() { vec2 q = gl_FragCoord.xy / 16.0; o = vec4(mix(c.rgb, vec3(q, 0.5), 0.6) * (int(gl_FragCoord.x + gl_FragCoord.y) % 4 == 0 ? 0.6 : 1.0), 1.0); }"));
        show = program(QUAD, "in vec2 uv; out vec4 o; uniform samplerCube t; void main() { vec2 a = vec2(uv.x * 6.2832, (uv.y - 0.5) * 3.1416); o = textureLod(t, vec3(cos(a.x) * cos(a.y), sin(a.y), sin(a.x) * cos(a.y)), 0.0); }");
        t = texture(GL_TEXTURE_CUBE_MAP, GL_LINEAR);
        for (i = 0; i < 6; i++) glTexImage2D(GL_TEXTURE_CUBE_MAP_POSITIVE_X + i, 0, GL_RGBA8, 16, 16, 0, GL_RGBA, GL_UNSIGNED_BYTE, NULL);
        glGenFramebuffers(1, &f);
        glBindFramebuffer(GL_FRAMEBUFFER, f);
        glFramebufferTexture(GL_FRAMEBUFFER, GL_COLOR_ATTACHMENT0, t, 0);
        complete("a layered cube");
    }
    glBindFramebuffer(GL_FRAMEBUFFER, f);
    glViewport(0, 0, 16, 16);
    glUseProgram(p);
    glBindVertexArray(empty_vao);
    glDrawArrays(GL_TRIANGLES, 0, 3);
    to_window();
    glBindTexture(GL_TEXTURE_CUBE_MAP, t);
    glEnable(GL_TEXTURE_CUBE_MAP_SEAMLESS);
    quad(show, -1, -1, 1, 1);
    glDisable(GL_TEXTURE_CUBE_MAP_SEAMLESS);
}
static void p_samplers(void)
{
    static GLuint p, t, s[3];
    static const GLint swz[4] = { GL_BLUE, GL_ONE, GL_RED, GL_ZERO };
    static const float border[4] = { 1, 1, 0, 1 };
    int i;
    if (!p) {
        unsigned char px[8 * 8 * 3];
        for (i = 0; i < 64; i++) { px[i * 3] = (i % 8) * 36; px[i * 3 + 1] = (i / 8) * 36; px[i * 3 + 2] = ((i ^ (i >> 3)) & 1) * 255; }
        p = program(QUAD, "in vec2 uv; out vec4 o; uniform sampler2D t; void main() { o = texture(t, uv * 1.6 - 0.3); }");
        t = texture(GL_TEXTURE_2D, GL_NEAREST);
        glPixelStorei(GL_UNPACK_ALIGNMENT, 1);
        glTexImage2D(GL_TEXTURE_2D, 0, GL_RGB8, 8, 8, 0, GL_RGB, GL_UNSIGNED_BYTE, px);
        glPixelStorei(GL_UNPACK_ALIGNMENT, 4);
        glGenerateMipmap(GL_TEXTURE_2D);
        glGenSamplers(3, s);
        glSamplerParameteri(s[0], GL_TEXTURE_MIN_FILTER, GL_NEAREST);
        glSamplerParameteri(s[0], GL_TEXTURE_MAG_FILTER, GL_NEAREST);
        glSamplerParameteri(s[0], GL_TEXTURE_WRAP_S, GL_MIRRORED_REPEAT);
        glSamplerParameteri(s[1], GL_TEXTURE_MIN_FILTER, GL_LINEAR);
        glSamplerParameteri(s[1], GL_TEXTURE_WRAP_S, GL_CLAMP_TO_BORDER);
        glSamplerParameteri(s[1], GL_TEXTURE_WRAP_T, GL_CLAMP_TO_BORDER);
        glSamplerParameterfv(s[1], GL_TEXTURE_BORDER_COLOR, border);
        glSamplerParameteri(s[2], GL_TEXTURE_MIN_FILTER, GL_NEAREST_MIPMAP_NEAREST);
        glSamplerParameterf(s[2], GL_TEXTURE_MIN_LOD, 1);
        glSamplerParameteri(s[2], GL_TEXTURE_MAG_FILTER, GL_NEAREST);
    }
    glBindTexture(GL_TEXTURE_2D, t);
    for (i = 0; i < 3; i++) {
        glBindSampler(0, s[i]);
        quad(p, -1 + i * 0.67f, 0.02f, -0.36f + i * 0.67f, 1);
    }
    glBindSampler(0, 0);
    glTexParameteriv(GL_TEXTURE_2D, GL_TEXTURE_SWIZZLE_RGBA, swz);
    quad(p, -1, -1, 1, -0.02f);
    glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_SWIZZLE_R, GL_RED);
    glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_SWIZZLE_G, GL_GREEN);
    glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_SWIZZLE_B, GL_BLUE);
}
static void p_packed(void)
{
    static GLuint p, v;
    if (!p) {
        /* Positions as signed 2:10:10:10, colours as unsigned, one a pair
         * of instances. */
        static const int c[4][2] = { { -160, -160 }, { 160, -160 }, { 0, 200 }, { 0, 0 } };
        unsigned pos[3], col[4];
        int i;
        for (i = 0; i < 3; i++) pos[i] = ((unsigned)c[i][0] & 1023) | ((unsigned)c[i][1] & 1023) << 10 | 1u << 30;
        col[0] = 1023u | 200u << 10 | 3u << 30; col[1] = 100u | 1023u << 10 | 300u << 20 | 3u << 30; col[2] = 1023u << 20 | 400u << 10 | 3u << 30; col[3] = 900u | 900u << 10 | 3u << 30;
        p = program("layout(location = 0) in vec4 pos; layout(location = 2) in vec4 col; layout(location = 5) in vec2 off; out vec4 c;\n"
                    "void main() { c = col; float i = float(gl_InstanceID); gl_Position = vec4(pos.xyz * 1.4 + vec3(mod(i, 4.0) * 0.48 - 0.72, floor(i / 4.0) * 0.8 - 0.4, 0.0), 1.0) + vec4(off, 0.0, 0.0); }", PLAIN);
        glGenVertexArrays(1, &v);
        glBindVertexArray(v);
        buffer(GL_ARRAY_BUFFER, pos, sizeof pos);
        glVertexAttribPointer(0, 4, GL_INT_2_10_10_10_REV, GL_TRUE, 0, (void *)0);
        buffer(GL_ARRAY_BUFFER, col, sizeof col);
        glVertexAttribPointer(2, GL_BGRA, GL_UNSIGNED_INT_2_10_10_10_REV, GL_TRUE, 0, (void *)0);
        glVertexAttribDivisor(2, 2);
        glEnableVertexAttribArray(0);
        glEnableVertexAttribArray(2);
    }
    glUseProgram(p);
    glBindVertexArray(v);
    glVertexAttrib2f(5, 0.0f, 0.05f);
    glDrawArraysInstanced(GL_TRIANGLES, 0, 3, 8);
}
static void p_dual(void)
{
    static GLuint p, bg;
    int i;
    if (!p) {
        p = attach(QUAD, NULL, "in vec2 uv; out vec4 a; out vec4 b; void main() { a = vec4(uv.x, 0.2, 0.1, 1.0); b = vec4(uv.y, uv.x, 0.5, 0.75); }");
        glBindFragDataLocationIndexed(p, 0, 0, "a");
        glBindFragDataLocationIndexed(p, 0, 1, "b");
        link(p);
        bg = program(QUAD, "in vec2 uv; layout(location = 0) out vec4 o; void main() { o = vec4(0.4, 0.8, uv.x, 1.0); }");
    }
    quad(bg, -1, -1, 1, 1);
    glEnable(GL_BLEND);
    for (i = 0; i < 3; i++) {
        if (i == 0) glBlendFunc(GL_ONE, GL_SRC1_COLOR);
        if (i == 1) glBlendFunc(GL_ONE_MINUS_SRC1_COLOR, GL_SRC1_ALPHA);
        if (i == 2) glBlendFunc(GL_SRC1_ALPHA, GL_ONE_MINUS_SRC1_ALPHA);
        quad(p, -0.9f + i * 0.62f, -0.8f, -0.35f + i * 0.62f, 0.8f);
    }
}
static void p_ms_texture(void)
{
    static GLuint p, show, t, f;
    if (!p) {
        p = program("out vec4 c; void main() { float a = float(gl_VertexID) * 2.0944 + 0.2; c = vec4(gl_VertexID == 0, gl_VertexID == 1, gl_VertexID == 2, 1.0); gl_Position = vec4(0.9 * cos(a), 0.9 * sin(a), 0.0, 1.0); }", PLAIN);
        show = program(QUAD, "in vec2 uv; out vec4 o; uniform sampler2DMS t; void main() { vec2 g = uv * 2.0; ivec2 h = ivec2(g); vec4 s = texelFetch(t, ivec2(fract(g) * vec2(textureSize(t))), h.x + 2 * h.y); o = vec4(s.rgb + 0.1 * vec3(h, 0), 1.0); }");
        glGenTextures(1, &t);
        glBindTexture(GL_TEXTURE_2D_MULTISAMPLE, t);
        glTexImage2DMultisample(GL_TEXTURE_2D_MULTISAMPLE, 4, GL_RGBA8, 12, 12, GL_TRUE);
        glGenFramebuffers(1, &f);
        glBindFramebuffer(GL_FRAMEBUFFER, f);
        glFramebufferTexture2D(GL_FRAMEBUFFER, GL_COLOR_ATTACHMENT0, GL_TEXTURE_2D_MULTISAMPLE, t, 0);
        complete("a multisampled texture");
    }
    glBindFramebuffer(GL_FRAMEBUFFER, f);
    glViewport(0, 0, 12, 12);
    glClearColor(0, 0, 0, 1);
    glClear(GL_COLOR_BUFFER_BIT);
    glUseProgram(p);
    glBindVertexArray(empty_vao);
    glDrawArrays(GL_TRIANGLES, 0, 3);
    to_window();
    glBindTexture(GL_TEXTURE_2D_MULTISAMPLE, t);
    quad(show, -1, -1, 1, 1);
}
static void p_provoking(void)
{
    static GLuint p, v;
    static const float pos[][2] = { { -0.9f, -0.2f }, { -0.5f, 0.8f }, { -0.1f, -0.2f }, { 0.3f, 0.8f }, { 0.7f, -0.2f } };
    static const unsigned short ix[] = { 0, 1, 2, 3, 4 };
    if (!p) {
        p = program("layout(location = 0) in vec2 pos; uniform vec3 at; flat out vec4 c; void main() { c = vec4(gl_VertexID & 1, (gl_VertexID >> 1) & 1, gl_VertexID >> 2, 1.0) * 0.8 + 0.2; gl_Position = vec4(pos * vec2(1.0, 0.5) + at.xy, at.z * (pos.x + 0.9), 1.0); }",
                    "flat in vec4 c; out vec4 o; void main() { o = vec4(c.rgb * (gl_PrimitiveID == 1 ? 0.7 : 1.0), 1.0); }");
        glGenVertexArrays(1, &v);
        glBindVertexArray(v);
        buffer(GL_ARRAY_BUFFER, pos, sizeof pos);
        buffer(GL_ELEMENT_ARRAY_BUFFER, ix, sizeof ix);
        glVertexAttribPointer(0, 2, GL_FLOAT, 0, 0, (void *)0);
        glEnableVertexAttribArray(0);
    }
    glUseProgram(p);
    glBindVertexArray(v);
    {
        GLint at = U(p, "at");
        PFNGLUNIFORM3FPROC u3 = (PFNGLUNIFORM3FPROC)need("glUniform3f");
        u3(at, 0.1f, 0.5f, 0);
        glDrawElements(GL_TRIANGLE_STRIP, 5, GL_UNSIGNED_SHORT, (void *)0);
        glProvokingVertex(GL_FIRST_VERTEX_CONVENTION);
        u3(at, 0.1f, -0.1f, 0);
        glDrawElements(GL_TRIANGLE_STRIP, 5, GL_UNSIGNED_SHORT, (void *)0);
        glProvokingVertex(GL_LAST_VERTEX_CONVENTION);
        /* Past the far plane, kept by clamping. */
        glEnable(GL_DEPTH_CLAMP);
        u3(at, 0.1f, -0.7f, 1.6f);
        glDrawElementsBaseVertex(GL_TRIANGLES, 3, GL_UNSIGNED_SHORT, (void *)0, 0);
        glDisable(GL_DEPTH_CLAMP);
        glDrawElementsBaseVertex(GL_TRIANGLES, 3, GL_UNSIGNED_SHORT, (void *)0, 2);
    }
}
static void p_lines(void)
{
    static GLuint p;
    if (!p) p = link(attach("void main() { float a = float(gl_VertexID) * 0.5; gl_Position = vec4(0.8 * cos(a), 0.8 * sin(a), 0.0, 1.0); }",
        "layout(lines) in; layout(line_strip, max_vertices = 4) out; out vec4 c; out float gl_ClipDistance[1]; void main() { for (int i = 0; i < 2; i++) { gl_Position = gl_in[i].gl_Position; c = vec4(1, 1, i, 1); gl_ClipDistance[0] = gl_Position.x + 0.5; EmitVertex(); }\n"
        " gl_Position = vec4(0.013, 0.021, 0, 1); c = vec4(0.3, float(gl_PrimitiveIDIn) * 0.08, 1, 1); gl_ClipDistance[0] = 0.4; EmitVertex(); }", PLAIN));
    glUseProgram(p);
    glBindVertexArray(empty_vao);
    glEnable(GL_CLIP_DISTANCE0);
    glDrawArrays(GL_LINE_STRIP, 0, 12);
    glDisable(GL_CLIP_DISTANCE0);
}

static Panel panels[] = {
    { "geometry shader", p_geometry }, { "adjacency", p_adjacency }, { "layered cube", p_layers }, { "samplers and swizzle", p_samplers },
    { "packed and divided attributes", p_packed }, { "two blend sources", p_dual }, { "multisample texture", p_ms_texture, 0.05 }, { "provoking vertices", p_provoking }, { "lines clipped", p_lines },
};

int main(int argc, char **argv)
{
    char path[MAX_PATH];
    GLint a, b, prof, i;
    GLuint q[2];
    GLuint64 t0, t1;
    GLsync s;
    int r;
    if (!start(3, 3, 1, 3 * P, 3 * P)) { printf("no context\n"); return 2; }
    ALL
    glGetIntegerv(GL_MAJOR_VERSION, &a);
    glGetIntegerv(GL_MINOR_VERSION, &b);
    glGetIntegerv(GL_CONTEXT_PROFILE_MASK, &prof);
    printf("version at least 3.3: %s, profile %d\n", a * 10 + b >= 33 ? "yes" : "no", prof);
    glBegin(GL_TRIANGLES);
    printf("glBegin in the core profile: 0x%x\n", glGetError());
    glEnable(GL_LIGHTING);
    printf("lighting: 0x%x\n", glGetError());
    glDrawArrays(GL_TRIANGLES, 0, 3);
    printf("drawing without a vertex array: 0x%x\n", glGetError());
    glDrawArrays(GL_QUADS, 0, 4);
    printf("quads: 0x%x\n", glGetError());
    { CREATE create = (CREATE)need("wglCreateContextAttribsARB"); int at[] = { 0x2091, 9, 0x2092, 1, 0 }; printf("a context of version 9.1: %s\n", create(dc, 0, at) ? "made" : "refused"); }
    printf("a function that isn't there: %s\n", wglGetProcAddress("glNoSuchThingEXT") ? "found" : "none");
    glGenVertexArrays(1, &empty_vao);
    glBindVertexArray(empty_vao);
    glGenQueries(2, q);
    glQueryCounter(q[0], GL_TIMESTAMP);
    glClear(GL_COLOR_BUFFER_BIT);
    glQueryCounter(q[1], GL_TIMESTAMP);
    glGetQueryObjectui64v(q[0], GL_QUERY_RESULT, &t0);
    glGetQueryObjectui64v(q[1], GL_QUERY_RESULT, &t1);
    printf("time passes: %s\n", t1 >= t0 && t0 > 0 ? "yes" : "no");
    s = glFenceSync(GL_SYNC_GPU_COMMANDS_COMPLETE, 0);
    i = glClientWaitSync(s, GL_SYNC_FLUSH_COMMANDS_BIT, 1000000000);
    printf("a fence: %s\n", i == GL_ALREADY_SIGNALED || i == GL_CONDITION_SATISFIED ? "signalled" : "not");
    glDeleteSync(s);
    { float v[2]; GLint n; glGetIntegerv(GL_MAX_GEOMETRY_OUTPUT_VERTICES, &n); printf("geometry output vertices 256: %s\n", n >= 256 ? "yes" : "no"); (void)v; }
    printf("errors left: 0x%x\n", glGetError());
    r = run(argc, argv, beside(path, argv[0], "gl6.ref"), panels, 9, 3, begin, finish);
    SwapBuffers(dc);
    printf("errors at the end: 0x%x\n", glGetError());
    return r;
}
