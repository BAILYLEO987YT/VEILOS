/* G6 test: OpenGL 3.0 and 3.1: framebuffer objects with float, integer and
 * several colour buffers, multisampling, array, integer, buffer and
 * rectangle textures, uniform blocks, instancing, transform feedback,
 * conditional rendering. See glt.h. */
#include "glt.h"

#define HEAD "#version 140\n"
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
F(PFNGLTEXBUFFERPROC, glTexBuffer) F(PFNGLCOMPRESSEDTEXIMAGE2DPROC, glCompressedTexImage2D) F(PFNGLGETUNIFORMBLOCKINDEXPROC, glGetUniformBlockIndex) F(PFNGLUNIFORMBLOCKBINDINGPROC, glUniformBlockBinding) \
F(PFNGLGETACTIVEUNIFORMBLOCKIVPROC, glGetActiveUniformBlockiv) F(PFNGLGETACTIVEUNIFORMSIVPROC, glGetActiveUniformsiv) F(PFNGLGETUNIFORMINDICESPROC, glGetUniformIndices) \
F(PFNGLGETSTRINGIPROC, glGetStringi) F(PFNGLBINDFRAGDATALOCATIONPROC, glBindFragDataLocation) F(PFNGLENABLEIPROC, glEnablei) F(PFNGLDISABLEIPROC, glDisablei) \
F(PFNGLCOLORMASKIPROC, glColorMaski) F(PFNGLGETINTEGERI_VPROC, glGetIntegeri_v) F(PFNGLTEXPARAMETERIIVPROC, glTexParameterIiv)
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

/* -----| the panels |----- */

static void p_float(void)
{
    static GLuint p, show, f, t;
    if (!p) {
        p = program(QUAD, "in vec2 uv; out vec4 o; uniform float k; void main() { o = vec4(uv * k, 4.0 - k, 1.0) * 1.5 - 0.5; }");
        show = program(QUAD, "in vec2 uv; out vec4 o; uniform sampler2D t; void main() { vec3 c = texture(t, uv).rgb; o = vec4(c / (1.0 + abs(c)) * 0.5 + 0.5, 1.0); }");
        glGenFramebuffers(1, &f);
        t = target2d(f, GL_COLOR_ATTACHMENT0, GL_RGBA16F, GL_RGBA, GL_FLOAT, 48);
        complete("RGBA16F");
    }
    glBindFramebuffer(GL_FRAMEBUFFER, f);
    glViewport(0, 0, 48, 48);
    glUseProgram(p);
    glUniform1f(U(p, "k"), 3);
    quad(p, -1, -1, 1, 1);
    /* Blended past 1: floats aren't clamped. */
    glEnable(GL_BLEND);
    glBlendFunc(GL_ONE, GL_ONE);
    glUniform1f(U(p, "k"), 6);
    quad(p, -0.5f, -0.5f, 0.75f, 0.5f);
    glDisable(GL_BLEND);
    to_window();
    glBindTexture(GL_TEXTURE_2D, t);
    quad(show, -1, -1, 1, 1);
}
static void p_mrt(void)
{
    static GLuint p, show, f, t[3];
    static const GLenum bufs[4] = { GL_COLOR_ATTACHMENT0, GL_NONE, GL_COLOR_ATTACHMENT1, GL_COLOR_ATTACHMENT2 };
    static const GLint ci[4] = { -7, 40, 3, 1 };
    static const GLuint cu[4] = { 9, 200, 0, 1 };
    static const GLfloat cf[4] = { 0.2f, 0.3f, 0.4f, 1 };
    if (!p) {
        p = attach(QUAD, NULL, "in vec2 uv; out vec4 a; out ivec4 b; out uvec2 c; void main() { a = vec4(uv, 0.5, 1.0); b = ivec4(uv * 100.0 - 50.0, -3, 7); c = uvec2(uv * 1000.0) ^ 5u; }");
        glBindFragDataLocation(p, 0, "a");
        glBindFragDataLocation(p, 2, "b");
        glBindFragDataLocation(p, 3, "c");
        link(p);
        show = program(QUAD, "in vec2 uv; out vec4 o; uniform sampler2D a; uniform isampler2D b; uniform usampler2D c; void main() { ivec2 q = ivec2(uv * 32.0);\n"
            "o = vec4(texelFetch(a, q, 0).r, float(texelFetch(b, q, 0).g + 50) / 100.0, float(texelFetch(c, q, 0).r % 256u) / 255.0, 1.0); }");
        glGenFramebuffers(1, &f);
        t[0] = target2d(f, GL_COLOR_ATTACHMENT0, GL_RGBA8, GL_RGBA, GL_UNSIGNED_BYTE, 32);
        t[1] = target2d(f, GL_COLOR_ATTACHMENT1, GL_RGBA8I, GL_RGBA_INTEGER, GL_BYTE, 32);
        t[2] = target2d(f, GL_COLOR_ATTACHMENT2, GL_RG16UI, GL_RG_INTEGER, GL_UNSIGNED_SHORT, 32);
        glDrawBuffers(4, bufs);
        complete("three targets");
    }
    glBindFramebuffer(GL_FRAMEBUFFER, f);
    glViewport(0, 0, 32, 32);
    glClearBufferfv(GL_COLOR, 0, cf);
    glClearBufferiv(GL_COLOR, 2, ci);
    glClearBufferuiv(GL_COLOR, 3, cu);
    quad(p, -0.75f, -0.75f, 0.75f, 0.75f);
    to_window();
    glUseProgram(show);
    glUniform1i(U(show, "b"), 1);
    glUniform1i(U(show, "c"), 2);
    glBindTexture(GL_TEXTURE_2D, t[0]);
    glActiveTexture(GL_TEXTURE1); glBindTexture(GL_TEXTURE_2D, t[1]);
    glActiveTexture(GL_TEXTURE2); glBindTexture(GL_TEXTURE_2D, t[2]);
    glActiveTexture(GL_TEXTURE0);
    quad(show, -1, -1, 1, 1);
}
static void p_msaa(void)
{
    static GLuint p, f, rb[2], v;
    static const float tri[] = { -0.9f, -0.8f, 1, 0.3f, 0.1f,  0.8f, -0.3f, 0.2f, 1, 0.3f,  -0.2f, 0.9f, 0.3f, 0.4f, 1,
                                 -0.5f, -0.9f, 1, 1, 0,  0.9f, 0.7f, 1, 0, 1,  0.7f, 0.85f, 0, 1, 1 };
    if (!p) {
        p = program("in vec2 pos; in vec3 col; out vec3 c; void main() { c = col; gl_Position = vec4(pos, col.b - 0.5, 1.0); }", "in vec3 c; out vec4 o; void main() { o = vec4(c, 1.0); }");
        glGenVertexArrays(1, &v);
        glBindVertexArray(v);
        buffer(GL_ARRAY_BUFFER, tri, sizeof tri);
        glVertexAttribPointer(glGetAttribLocation(p, "pos"), 2, GL_FLOAT, 0, 20, (void *)0);
        glVertexAttribPointer(glGetAttribLocation(p, "col"), 3, GL_FLOAT, 0, 20, (void *)8);
        glEnableVertexAttribArray(0);
        glEnableVertexAttribArray(1);
        glGenFramebuffers(1, &f);
        glGenRenderbuffers(2, rb);
        glBindFramebuffer(GL_FRAMEBUFFER, f);
        glBindRenderbuffer(GL_RENDERBUFFER, rb[0]);
        glRenderbufferStorageMultisample(GL_RENDERBUFFER, 4, GL_RGBA8, P, P);
        glFramebufferRenderbuffer(GL_FRAMEBUFFER, GL_COLOR_ATTACHMENT0, GL_RENDERBUFFER, rb[0]);
        glBindRenderbuffer(GL_RENDERBUFFER, rb[1]);
        glRenderbufferStorageMultisample(GL_RENDERBUFFER, 4, GL_DEPTH24_STENCIL8, P, P);
        glFramebufferRenderbuffer(GL_FRAMEBUFFER, GL_DEPTH_STENCIL_ATTACHMENT, GL_RENDERBUFFER, rb[1]);
        complete("multisampled");
    }
    glBindFramebuffer(GL_FRAMEBUFFER, f);
    glViewport(0, 0, P, P);
    glClearColor(0.1f, 0.1f, 0.1f, 1);
    glClear(GL_COLOR_BUFFER_BIT);
    glClearBufferfi(GL_DEPTH_STENCIL, 0, 1.0f, 0);
    glEnable(GL_DEPTH_TEST);
    glUseProgram(p);
    glBindVertexArray(v);
    glDrawArrays(GL_TRIANGLES, 0, 6);
    glBindFramebuffer(GL_READ_FRAMEBUFFER, f);
    glBindFramebuffer(GL_DRAW_FRAMEBUFFER, 0);
    glBlitFramebuffer(0, 0, P, P, cur_x, cur_y, cur_x + P, cur_y + P, GL_COLOR_BUFFER_BIT, GL_NEAREST);
}
static void p_array(void)
{
    static GLuint p, p1, t, t1, f;
    int i;
    if (!p) {
        unsigned char px[8 * 8 * 4];
        int x, y;
        p = program(QUAD, "in vec2 uv; out vec4 o; uniform sampler2DArray a; void main() { vec2 g = uv * 2.0; float layer = floor(g.x) + 2.0 * floor(g.y); o = textureGrad(a, vec3(fract(g), layer), dFdx(g), dFdy(g)); }");
        p1 = program(QUAD, "in vec2 uv; out vec4 o; uniform sampler1DArray a; void main() { o = texture(a, vec2(uv.x, uv.y * 4.0 - 0.5)) + 0.0 * vec4(textureSize(a, 0), 0, 0); }");
        t = texture(GL_TEXTURE_2D_ARRAY, GL_LINEAR);
        glTexParameteri(GL_TEXTURE_2D_ARRAY, GL_TEXTURE_MIN_FILTER, GL_LINEAR_MIPMAP_NEAREST);
        glTexImage3D(GL_TEXTURE_2D_ARRAY, 0, GL_RGBA8, 8, 8, 4, 0, GL_RGBA, GL_UNSIGNED_BYTE, NULL);
        for (i = 0; i < 3; i++) {
            for (y = 0; y < 8; y++) for (x = 0; x < 8; x++) {
                unsigned char *q = px + (y * 8 + x) * 4;
                q[0] = i == 0 ? 255 : x * 32; q[1] = i == 1 ? 255 : y * 32; q[2] = i == 2 ? 255 : ((x ^ y) & 1) * 180; q[3] = 255;
            }
            glTexSubImage3D(GL_TEXTURE_2D_ARRAY, 0, 0, 0, i, 8, 8, 1, GL_RGBA, GL_UNSIGNED_BYTE, px);
        }
        /* The last layer is drawn into. */
        glGenFramebuffers(1, &f);
        glBindFramebuffer(GL_FRAMEBUFFER, f);
        glFramebufferTextureLayer(GL_FRAMEBUFFER, GL_COLOR_ATTACHMENT0, t, 0, 3);
        complete("an array's layer");
        glViewport(0, 0, 8, 8);
        glClearColor(0.9f, 0.9f, 0.2f, 1);
        glClear(GL_COLOR_BUFFER_BIT);
        glEnable(GL_SCISSOR_TEST);
        glScissor(2, 3, 4, 2);
        glClearColor(0.1f, 0.1f, 0.6f, 1);
        glClear(GL_COLOR_BUFFER_BIT);
        glDisable(GL_SCISSOR_TEST);
        glGenerateMipmap(GL_TEXTURE_2D_ARRAY);
        t1 = texture(GL_TEXTURE_1D_ARRAY, GL_LINEAR);
        glTexImage2D(GL_TEXTURE_1D_ARRAY, 0, GL_RGBA8, 16, 4, 0, GL_RGBA, GL_UNSIGNED_BYTE, px);
        to_window();
    }
    glBindTexture(GL_TEXTURE_2D_ARRAY, t);
    quad(p, -1, -0.5f, 1, 1);
    glBindTexture(GL_TEXTURE_1D_ARRAY, t1);
    quad(p1, -1, -1, 1, -0.55f);
}
static void p_instances(void)
{
    static GLuint p, b, v;
    static const unsigned short ix[] = { 0, 1, 2, 3, 0xFFFF, 4, 5, 6, 7 };
    static const float pos[] = { -1, -1, 1, -1, -1, 0, 1, 0,  -0.3f, 0.2f, 0.3f, 0.2f, -0.3f, 1, 0.3f, 1 };
    GLuint blk;
    GLint size, off;
    if (!p) {
        float d[256];
        int i;
        GLuint ui;
        const char *n = "rot";
        p = program(
            "in vec2 pos; out vec3 c; layout(std140) uniform Items { vec4 place[9]; mat2 rot; float scale; vec3 tint[3]; bool dark; };\n"
            "void main() { c = tint[gl_InstanceID % 3] * (dark ? 0.6 : 1.0); gl_Position = vec4(rot * pos * scale * place[gl_InstanceID].z + place[gl_InstanceID].xy, 0.0, 1.0); }",
            "in vec3 c; out vec4 o; void main() { o = vec4(c, 1.0); }");
        blk = glGetUniformBlockIndex(p, "Items");
        glGetActiveUniformBlockiv(p, blk, GL_UNIFORM_BLOCK_DATA_SIZE, &size);
        glGetUniformIndices(p, 1, &n, &ui);
        glGetActiveUniformsiv(p, 1, &ui, GL_UNIFORM_OFFSET, &off);
        printf("uniform block: %d bytes, rot at %d\n", size, off);
        memset(d, 0, sizeof d);
        for (i = 0; i < 9; i++) { d[i * 4] = -0.66f + (i % 3) * 0.66f; d[i * 4 + 1] = -0.66f + (i / 3) * 0.66f; d[i * 4 + 2] = 0.6f + i * 0.05f; }
        d[36] = 0.9553f; d[37] = 0.2955f; d[40] = -0.2955f; d[41] = 0.9553f;
        d[44] = 0.3f;
        d[48] = 1; d[49] = 0.4f; d[50] = 0.3f; d[52] = 0.3f; d[53] = 1; d[54] = 0.4f; d[56] = 0.4f; d[57] = 0.5f; d[58] = 1;
        ((int *)d)[59] = 0;
        ((int *)d)[60] = 1;
        b = buffer(GL_UNIFORM_BUFFER, d, sizeof d);
        glUniformBlockBinding(p, blk, 3);
        glGenVertexArrays(1, &v);
        glBindVertexArray(v);
        buffer(GL_ARRAY_BUFFER, pos, sizeof pos);
        buffer(GL_ELEMENT_ARRAY_BUFFER, ix, sizeof ix);
        glVertexAttribPointer(0, 2, GL_FLOAT, 0, 0, (void *)0);
        glEnableVertexAttribArray(0);
    }
    glBindBufferBase(GL_UNIFORM_BUFFER, 3, b);
    glUseProgram(p);
    glBindVertexArray(v);
    glEnable(GL_PRIMITIVE_RESTART);
    glPrimitiveRestartIndex(0xFFFF);
    glDrawElementsInstanced(GL_TRIANGLE_STRIP, 9, GL_UNSIGNED_SHORT, (void *)0, 9);
    glDisable(GL_PRIMITIVE_RESTART);
}
static void p_feedback(void)
{
    static GLuint p, show, tb, v, bt;
    static const char *names[2] = { "gl_Position", "col[1]" };
    GLuint q[2], n, m;
    if (!p) {
        p = attach("uniform float t; out vec3 col[2]; void main() { float a = float(gl_VertexID) * 0.7 + t; gl_Position = vec4(cos(a), sin(a), 0.0, 1.0 + float(gl_VertexID) * 0.03); col[0] = vec3(0.0); col[1] = vec3(0.5 + 0.5 * sin(a * vec3(1.0, 2.0, 3.0))); }", NULL, NULL);
        glTransformFeedbackVaryings(p, 2, names, GL_INTERLEAVED_ATTRIBS);
        link(p);
        show = program("uniform samplerBuffer extra; in vec4 pos; in vec3 col; out vec3 c; void main() { c = col * texelFetch(extra, gl_VertexID % textureSize(extra)).rgb; gl_Position = pos * vec4(0.95, 0.95, 1.0, 1.0); }", "in vec3 c; out vec4 o; void main() { o = vec4(c, 1.0); }");
        glGenBuffers(1, &tb);
        glBindBuffer(GL_ARRAY_BUFFER, tb);
        glBufferData(GL_ARRAY_BUFFER, 28 * 40, NULL, GL_DYNAMIC_COPY);
        glGenVertexArrays(1, &v);
        glBindVertexArray(v);
        glVertexAttribPointer(glGetAttribLocation(show, "pos"), 4, GL_FLOAT, 0, 28, (void *)0);
        glVertexAttribPointer(glGetAttribLocation(show, "col"), 3, GL_FLOAT, 0, 28, (void *)16);
        glEnableVertexAttribArray(0);
        glEnableVertexAttribArray(1);
        {
            static const unsigned char k[12] = { 255, 255, 255, 255, 200, 255, 100, 255, 100, 255, 255, 255 };
            GLuint b = buffer(GL_TEXTURE_BUFFER, k, 12);
            glGenTextures(1, &bt);
            glBindTexture(GL_TEXTURE_BUFFER, bt);
            glTexBuffer(GL_TEXTURE_BUFFER, GL_RGBA8, b);
        }
    }
    glGenQueries(2, q);
    glUseProgram(p);
    glUniform1f(U(p, "t"), 0.3f);
    glBindBufferBase(GL_TRANSFORM_FEEDBACK_BUFFER, 0, tb);
    glEnable(GL_RASTERIZER_DISCARD);
    glBeginQuery(GL_TRANSFORM_FEEDBACK_PRIMITIVES_WRITTEN, q[0]);
    glBeginQuery(GL_PRIMITIVES_GENERATED, q[1]);
    glBeginTransformFeedback(GL_TRIANGLES);
    /* 14 triangles, of which the buffer holds 13. */
    glBindVertexArray(empty_vao);
    glDrawArrays(GL_TRIANGLES, 0, 42);
    glEndTransformFeedback();
    glEndQuery(GL_TRANSFORM_FEEDBACK_PRIMITIVES_WRITTEN);
    glEndQuery(GL_PRIMITIVES_GENERATED);
    glDisable(GL_RASTERIZER_DISCARD);
    glGetQueryObjectuiv(q[0], GL_QUERY_RESULT, &n);
    glGetQueryObjectuiv(q[1], GL_QUERY_RESULT, &m);
    {
        float d[7];
        glBindBuffer(GL_ARRAY_BUFFER, tb);
        glGetBufferSubData(GL_ARRAY_BUFFER, 28 * 5, 28, d);
        printf("transform feedback: %u of %u primitives; vertex 5: %.3f %.3f %.3f %.3f, %.3f %.3f %.3f\n", n, m, d[0], d[1], d[2], d[3], d[4], d[5], d[6]);
    }
    glBindTexture(GL_TEXTURE_BUFFER, bt);
    glUseProgram(show);
    glBindVertexArray(v);
    glDrawArrays(GL_TRIANGLES, 0, 39);
}
static void p_formats(void)
{
    static GLuint p, t[6], s;
    int i;
    if (!p) {
        float px[16][3], one[4][4];
        int x;
        p = program(QUAD, "in vec2 uv; out vec4 o; uniform sampler2D t; uniform float k; void main() { o = vec4(texture(t, uv).rgb * k, 1.0); }");
        s = program(QUAD, "in vec2 uv; out vec4 o; uniform sampler2DRect t; void main() { o = texture(t, uv * vec2(textureSize(t))); }");
        for (x = 0; x < 16; x++) { px[x][0] = x * 0.13f; px[x][1] = (float)pow(1.4, x) * 0.01f; px[x][2] = 1.0f / (x + 1); }
        t[0] = texture(GL_TEXTURE_2D, GL_LINEAR);
        glTexImage2D(GL_TEXTURE_2D, 0, GL_R11F_G11F_B10F, 4, 4, 0, GL_RGB, GL_FLOAT, px);
        t[1] = texture(GL_TEXTURE_2D, GL_LINEAR);
        glTexImage2D(GL_TEXTURE_2D, 0, GL_RGB9_E5, 4, 4, 0, GL_RGB, GL_FLOAT, px);
        t[2] = texture(GL_TEXTURE_2D, GL_LINEAR);
        glTexImage2D(GL_TEXTURE_2D, 0, GL_RG16F, 4, 4, 0, GL_RGB, GL_FLOAT, px);
        t[3] = texture(GL_TEXTURE_2D, GL_LINEAR);
        glTexImage2D(GL_TEXTURE_2D, 0, GL_RGB8_SNORM, 4, 4, 0, GL_RGB, GL_FLOAT, px);
        t[4] = texture(GL_TEXTURE_2D, GL_NEAREST);
        {
            /* A red-green compressed one: a block of eight levels, one of six. */
            static const unsigned char rg[16] = { 250, 10, 0x88, 0xC6, 0xFA, 0x88, 0xC6, 0xFA, 40, 220, 0x05, 0x39, 0x77, 0xFA, 0xC6, 0x88 };
            glCompressedTexImage2D(GL_TEXTURE_2D, 0, GL_COMPRESSED_RG_RGTC2, 4, 4, 0, 16, rg);
        }
        for (x = 0; x < 16; x++) one[x / 4][x % 4] = x / 15.0f;
        t[5] = texture(GL_TEXTURE_RECTANGLE, GL_LINEAR);
        glTexImage2D(GL_TEXTURE_RECTANGLE, 0, GL_R32F, 4, 4, 0, GL_RED, GL_FLOAT, one);
    }
    glUseProgram(p);
    for (i = 0; i < 5; i++) {
        glUniform1f(U(p, "k"), i < 3 ? 0.6f : 1.0f);
        glBindTexture(GL_TEXTURE_2D, t[i]);
        quad(p, -1 + (i % 3) * 0.67f, i / 3 * -1.0f + 0.05f, -0.4f + (i % 3) * 0.67f, i / 3 * -1.0f + 1);
    }
    glBindTexture(GL_TEXTURE_RECTANGLE, t[5]);
    quad(s, 0.34f, -0.95f, 1, 0);
}
static void p_conditional(void)
{
    static GLuint p, f, t, show, vi, pi;
    GLuint q[2], n;
    if (!p) {
        static const int ids[8] = { 1, -2, 3, -4, 5, -6, 7, -8 };
        p = program(QUAD, "in vec2 uv; out vec4 o; uniform vec4 c; void main() { o = c; }");
        /* A 32-bit float depth buffer, shown as shades. */
        glGenFramebuffers(1, &f);
        t = target2d(f, GL_DEPTH_ATTACHMENT, GL_DEPTH_COMPONENT32F, GL_DEPTH_COMPONENT, GL_FLOAT, 32);
        glDrawBuffer(GL_NONE);
        glReadBuffer(GL_NONE);
        complete("depth alone");
        show = program(QUAD, "in vec2 uv; out vec4 o; uniform sampler2D t; void main() { o = vec4(texture(t, uv).rrr, 1.0); }");
        pi = program("in ivec2 id; out vec4 c; void main() { c = vec4(float(id.x > 0), abs(float(id.x)) / 8.0, float(id.x & 1), 1.0); gl_PointSize = 9.0; gl_Position = vec4(float(gl_VertexID) * 0.25 - 0.87, -0.85, 0.0, 1.0); }", "in vec4 c; out vec4 o; void main() { o = c; }");
        glGenVertexArrays(1, &vi);
        glBindVertexArray(vi);
        buffer(GL_ARRAY_BUFFER, ids, sizeof ids);
        glVertexAttribIPointer(glGetAttribLocation(pi, "id"), 1, GL_INT, 0, (void *)0);
        glEnableVertexAttribArray(0);
    }
    glGenQueries(2, q);
    glUseProgram(p);
    glUniform4f(U(p, "c"), 0.5f, 0.5f, 0.6f, 1);
    glBeginQuery(GL_SAMPLES_PASSED, q[0]);
    quad(p, -0.9f, 0.1f, 0.1f, 0.9f);
    glEndQuery(GL_SAMPLES_PASSED);
    glBeginQuery(GL_SAMPLES_PASSED, q[1]);
    quad(p, 2, 2, 3, 3);
    glEndQuery(GL_SAMPLES_PASSED);
    glGetQueryObjectuiv(q[0], GL_QUERY_RESULT, &n);
    glBeginConditionalRender(q[0], GL_QUERY_WAIT);
    glUniform4f(U(p, "c"), 0.2f, 0.9f, 0.3f, 1);
    quad(p, -0.7f, 0.3f, -0.1f, 0.7f);
    glEndConditionalRender();
    glBeginConditionalRender(q[1], GL_QUERY_WAIT);
    glUniform4f(U(p, "c"), 1, 0, 0, 1);
    quad(p, -1, -1, 1, 1);
    glEndConditionalRender();
    glBindFramebuffer(GL_FRAMEBUFFER, f);
    glViewport(0, 0, 32, 32);
    glClearDepth(0.75);
    glClear(GL_DEPTH_BUFFER_BIT);
    glClearDepth(1);
    glEnable(GL_DEPTH_TEST);
    glDepthRange(0, 0.5);
    quad(p, -0.5f, -0.5f, 0.5f, 0.5f);
    glDepthRange(0, 1);
    glDisable(GL_DEPTH_TEST);
    to_window();
    glBindTexture(GL_TEXTURE_2D, t);
    quad(show, 0.3f, 0.1f, 0.9f, 0.9f);
    glEnable(0x8642);
    glUseProgram(pi);
    glBindVertexArray(vi);
    glDrawArrays(GL_POINTS, 0, 8);
    glDisable(0x8642);
}
static void p_interp(void)
{
    static GLuint p, f, t, show;
    if (!p) {
        p = program("uniform vec4 r; smooth out vec2 a; noperspective out vec2 b; flat out int id; void main() { vec2 q = vec2(gl_VertexID & 1, gl_VertexID >> 1); a = b = q; id = gl_VertexID; float w = 1.0 + 3.0 * q.y; gl_Position = vec4(mix(r.xy, r.zw, q) * w, 0.0, w); }",
                    "smooth in vec2 a; noperspective in vec2 b; flat in int id; out vec4 o; void main() { vec2 q = gl_FragCoord.x < 24.0 ? a : b; vec2 g = floor(q * 6.0); o = vec4(vec3(mod(g.x + g.y, 2.0)) * vec3(q, 1.0), 1.0) + vec4(0.0, 0.0, float(id) * 0.2, 0.0); }");
        glGenFramebuffers(1, &f);
        t = target2d(f, GL_COLOR_ATTACHMENT0, GL_SRGB8_ALPHA8, GL_RGBA, GL_UNSIGNED_BYTE, 48);
        complete("sRGB");
        show = program(QUAD, "in vec2 uv; out vec4 o; uniform sampler2D t; void main() { o = textureOffset(t, uv, ivec2(1, 0)); }");
    }
    glBindFramebuffer(GL_FRAMEBUFFER, f);
    glViewport(0, 0, 48, 48);
    glEnable(GL_FRAMEBUFFER_SRGB);
    glClearColor(0.2f, 0.2f, 0.2f, 1);
    glClear(GL_COLOR_BUFFER_BIT);
    quad(p, -0.9f, -0.9f, 0.9f, 0.9f);
    glDisable(GL_FRAMEBUFFER_SRGB);
    /* Enlarged with filtering, and mirrored. */
    glBindFramebuffer(GL_READ_FRAMEBUFFER, f);
    glBindFramebuffer(GL_DRAW_FRAMEBUFFER, 0);
    glBlitFramebuffer(0, 0, 48, 48, cur_x + P, cur_y + 32, cur_x, cur_y + P, GL_COLOR_BUFFER_BIT, GL_LINEAR);
    to_window();
    glBindTexture(GL_TEXTURE_2D, t);
    quad(show, -1, -1, 1, -0.4f);
}

static Panel panels[] = {
    { "float target", p_float }, { "several targets", p_mrt }, { "multisampling", p_msaa }, { "array textures", p_array },
    { "instances and blocks", p_instances }, { "transform feedback", p_feedback }, { "texture formats", p_formats }, { "conditions and depth", p_conditional },
    { "interpolation and blits", p_interp },
};

/* A window that keeps alpha, as programs ask for it. */
static void alpha_window(void)
{
    typedef BOOL (WINAPI *CHOOSE)(HDC, const int *, const FLOAT *, UINT, int *, UINT *);
    void (WINAPI *pos)(GLint, GLint) = (void *)need("glWindowPos2i");
    CHOOSE choose = (CHOOSE)need("wglChoosePixelFormatARB");
    /* Drawn to a window, double, OpenGL, RGBA, 8 bits of each, 24 of depth. */
    static const int want[] = { 0x2001, 1, 0x2011, 1, 0x2010, 1, 0x2013, 0x202B, 0x2015, 8, 0x2017, 8, 0x2019, 8, 0x201B, 8, 0x2022, 24, 0 };
    HWND w = CreateWindowExA(0, "glt", "alpha", WS_POPUP, 0, 0, 64, 64, NULL, NULL, GetModuleHandleA(NULL), NULL);
    HDC d = GetDC(w);
    PIXELFORMATDESCRIPTOR pfd;
    HGLRC c;
    UINT n = 0;
    int f = 0;
    GLint bits = 0;
    unsigned char px[4][4];
    static const unsigned char one[4] = { 10, 20, 30, 40 };
    printf("a format with alpha: %s\n", choose(d, want, NULL, 1, &f, &n) && n ? "yes" : "no");
    if (!n) return;
    DescribePixelFormat(d, f, sizeof pfd, &pfd);
    printf("set: %d\n", SetPixelFormat(d, f, &pfd));
    c = wglCreateContext(d);
    printf("current: %d\n", wglMakeCurrent(d, c));
    glGetIntegerv(GL_ALPHA_BITS, &bits);
    glClearColor(0.2f, 0.4f, 0.6f, 0.2f);
    glClear(GL_COLOR_BUFFER_BIT);
    glReadPixels(5, 5, 1, 1, GL_RGBA, GL_UNSIGNED_BYTE, px[0]);
    /* Blended by the alpha that's there, which stays. */
    glEnable(GL_BLEND);
    glBlendFunc(GL_DST_ALPHA, GL_ONE_MINUS_DST_ALPHA);
    glColorMask(1, 1, 1, 0);
    glColor4f(1, 0, 0, 0.8f);
    glRectf(-1, -1, 1, 1);
    glReadPixels(5, 5, 1, 1, GL_RGBA, GL_UNSIGNED_BYTE, px[1]);
    glDisable(GL_BLEND);
    glColorMask(1, 1, 1, 1);
    pos(8, 8);
    glDrawPixels(1, 1, GL_RGBA, GL_UNSIGNED_BYTE, one);
    pos(12, 12);
    glCopyPixels(8, 8, 1, 1, GL_COLOR);
    glReadPixels(8, 8, 1, 1, GL_RGBA, GL_UNSIGNED_BYTE, px[2]);
    glReadPixels(12, 12, 1, 1, GL_RGBA, GL_UNSIGNED_BYTE, px[3]);
    printf("alpha bits: %d, cleared: %d, blended: %d %d %d %d, drawn: %d %d, copied: %d %d, error 0x%x\n", bits, px[0][3], px[1][0], px[1][1], px[1][2], px[1][3],
        px[2][0], px[2][3], px[3][0], px[3][3], glGetError());
    wglMakeCurrent(dc, rc);
    wglDeleteContext(c);
    ReleaseDC(w, d);
    DestroyWindow(w);
}

int main(int argc, char **argv)
{
    char path[MAX_PATH];
    GLint n = 0, i, found = 0, a, b;
    GLuint buf[2];
    float *m;
    int r;
    if (!start(3, 1, 0, 3 * P, 3 * P)) { printf("no context\n"); return 2; }
    ALL
    glGetIntegerv(GL_MAJOR_VERSION, &a);
    glGetIntegerv(GL_MINOR_VERSION, &b);
    printf("version at least 3.1: %s\n", a * 10 + b >= 31 ? "yes" : "no");
    glGetIntegerv(GL_NUM_EXTENSIONS, &n);
    for (i = 0; i < n; i++) if (!strcmp((const char *)glGetStringi(GL_EXTENSIONS, i), "GL_ARB_texture_float") || !strcmp((const char *)glGetStringi(GL_EXTENSIONS, i), "GL_ARB_map_buffer_range")) found = 1;
    printf("extensions one by one: %s\n", found ? "yes" : "no");
    glGetIntegerv(GL_MAX_SAMPLES, &a);
    glGetIntegerv(GL_MAX_COLOR_ATTACHMENTS, &b);
    glGetIntegerv(GL_MAX_UNIFORM_BLOCK_SIZE, &i);
    printf("samples 4: %s, colour attachments 8: %s, blocks of 16384: %s\n", a >= 4 ? "yes" : "no", b >= 8 ? "yes" : "no", i >= 16384 ? "yes" : "no");
    /* Mapping a part, and copying between buffers. */
    glGenBuffers(2, buf);
    glBindBuffer(GL_COPY_READ_BUFFER, buf[0]);
    glBindBuffer(GL_COPY_WRITE_BUFFER, buf[1]);
    glBufferData(GL_COPY_READ_BUFFER, 32, NULL, GL_STATIC_DRAW);
    glBufferData(GL_COPY_WRITE_BUFFER, 32, NULL, GL_STATIC_DRAW);
    m = glMapBufferRange(GL_COPY_READ_BUFFER, 8, 8, GL_MAP_WRITE_BIT | GL_MAP_INVALIDATE_RANGE_BIT);
    m[0] = 1.5f; m[1] = -2.5f;
    glBufferSubData(GL_COPY_READ_BUFFER, 0, 4, m);
    printf("changing a mapped buffer: 0x%x\n", glGetError());
    printf("unmapped: %d\n", glUnmapBuffer(GL_COPY_READ_BUFFER));
    glCopyBufferSubData(GL_COPY_READ_BUFFER, GL_COPY_WRITE_BUFFER, 8, 0, 8);
    { float d[2]; glGetBufferSubData(GL_COPY_WRITE_BUFFER, 0, 8, d); printf("copied: %.1f %.1f\n", d[0], d[1]); }
    glMapBufferRange(GL_COPY_READ_BUFFER, 0, 64, GL_MAP_READ_BIT);
    printf("mapping past the end: 0x%x\n", glGetError());
    /* Errors of framebuffers and integer attributes. */
    {
        GLuint f, p;
        GLint ok;
        glGenFramebuffers(1, &f);
        glBindFramebuffer(GL_FRAMEBUFFER, f);
        printf("an empty framebuffer: 0x%x\n", glCheckFramebufferStatus(GL_FRAMEBUFFER));
        glClear(GL_COLOR_BUFFER_BIT);
        printf("clearing it: 0x%x\n", glGetError());
        glBindFramebuffer(GL_FRAMEBUFFER, 0);
        p = glCreateProgram();
        glAttachShader(p, shader(GL_VERTEX_SHADER, HEAD, "uniform A { vec4 a; }; void main() { gl_Position = a; }"));
        glAttachShader(p, shader(GL_FRAGMENT_SHADER, HEAD, "uniform A { vec3 a; vec4 b; }; out vec4 o; void main() { o = a.xyzx + b; }"));
        glLinkProgram(p);
        glGetProgramiv(p, GL_LINK_STATUS, &ok);
        printf("blocks that differ: %s\n", ok ? "link" : "refused");
    }
    glGenVertexArrays(1, &empty_vao);
    alpha_window();
    printf("errors left: 0x%x\n", glGetError());
    r = run(argc, argv, beside(path, argv[0], "gl5.ref"), panels, 9, 3, begin, finish);
    SwapBuffers(dc);
    printf("errors at the end: 0x%x\n", glGetError());
    return r;
}
