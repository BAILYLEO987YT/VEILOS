/* What reaches past the end: indices, attributes, instanced ones, arrays
 * and uniform blocks in shaders, texels, layers. OpenGL leaves what they
 * give undefined; opengl32.dll gives zeros (an attribute's w 1) and touches
 * nothing outside the buffer. GL 3.3 core. See glt.h. */
#pragma GCC diagnostic ignored "-Wunused-function"
#include "glt.h"

#define ALL \
F(PFNGLCREATESHADERPROC, glCreateShader) F(PFNGLSHADERSOURCEPROC, glShaderSource) F(PFNGLCOMPILESHADERPROC, glCompileShader) \
F(PFNGLCREATEPROGRAMPROC, glCreateProgram) F(PFNGLATTACHSHADERPROC, glAttachShader) F(PFNGLLINKPROGRAMPROC, glLinkProgram) \
F(PFNGLGETPROGRAMIVPROC, glGetProgramiv) F(PFNGLGETPROGRAMINFOLOGPROC, glGetProgramInfoLog) F(PFNGLUSEPROGRAMPROC, glUseProgram) \
F(PFNGLGETUNIFORMLOCATIONPROC, glGetUniformLocation) F(PFNGLUNIFORM1IPROC, glUniform1i) F(PFNGLUNIFORM1FVPROC, glUniform1fv) \
F(PFNGLGENBUFFERSPROC, glGenBuffers) F(PFNGLBINDBUFFERPROC, glBindBuffer) F(PFNGLBUFFERDATAPROC, glBufferData) F(PFNGLBINDBUFFERBASEPROC, glBindBufferBase) \
F(PFNGLGENVERTEXARRAYSPROC, glGenVertexArrays) F(PFNGLBINDVERTEXARRAYPROC, glBindVertexArray) F(PFNGLVERTEXATTRIBPOINTERPROC, glVertexAttribPointer) \
F(PFNGLENABLEVERTEXATTRIBARRAYPROC, glEnableVertexAttribArray) F(PFNGLVERTEXATTRIBDIVISORPROC, glVertexAttribDivisor) \
F(PFNGLGENFRAMEBUFFERSPROC, glGenFramebuffers) F(PFNGLBINDFRAMEBUFFERPROC, glBindFramebuffer) F(PFNGLFRAMEBUFFERTEXTUREPROC, glFramebufferTexture) \
F(PFNGLCHECKFRAMEBUFFERSTATUSPROC, glCheckFramebufferStatus) F(PFNGLFRAMEBUFFERTEXTURELAYERPROC, glFramebufferTextureLayer) F(PFNGLTEXIMAGE3DPROC, glTexImage3D) F(PFNGLTEXBUFFERPROC, glTexBuffer) \
F(PFNGLDRAWARRAYSINSTANCEDPROC, glDrawArraysInstanced) F(PFNGLDRAWELEMENTSBASEVERTEXPROC, glDrawElementsBaseVertex)
#define F(t, n) static t n;
ALL
#undef F
#define F(t, n) n = (t)need(#n);

static void stage(GLuint p, GLenum kind, const char *src)
{
    const char *v[2] = { "#version 330 core\n", src };
    GLuint s = glCreateShader(kind);
    glShaderSource(s, 2, v, NULL);
    glCompileShader(s);
    glAttachShader(p, s);
}
static GLuint program(const char *vs, const char *gs, const char *fs)
{
    GLuint p = glCreateProgram();
    GLint ok;
    stage(p, GL_VERTEX_SHADER, vs);
    if (gs) stage(p, GL_GEOMETRY_SHADER, gs);
    stage(p, GL_FRAGMENT_SHADER, fs);
    glLinkProgram(p);
    glGetProgramiv(p, GL_LINK_STATUS, &ok);
    if (!ok) { char log[2000]; glGetProgramInfoLog(p, 2000, NULL, log); printf("link: %s\n", log); }
    glUseProgram(p);
    return p;
}
static GLuint filled(GLenum target, const void *d, int size)
{
    GLuint b;
    glGenBuffers(1, &b);
    glBindBuffer(target, b);
    glBufferData(target, size, d, GL_STATIC_DRAW);
    return b;
}
/* The first pixel, drawn into floats. */
static void show(const char *what)
{
    float f[4] = { -1, -1, -1, -1 };
    glReadPixels(0, 0, 1, 1, GL_RGBA, GL_FLOAT, f);
    printf("%s: %g %g %g %g, error 0x%x\n", what, f[0], f[1], f[2], f[3], glGetError());
    glClear(GL_COLOR_BUFFER_BIT | GL_DEPTH_BUFFER_BIT);
}
static GLuint layers(GLenum internal, GLenum format, GLenum kind, int n)
{
    GLuint t;
    glGenTextures(1, &t);
    glBindTexture(GL_TEXTURE_2D_ARRAY, t);
    glTexParameteri(GL_TEXTURE_2D_ARRAY, GL_TEXTURE_MIN_FILTER, GL_NEAREST);
    glTexImage3D(GL_TEXTURE_2D_ARRAY, 0, internal, 8, 8, n, 0, format, kind, NULL);
    return t;
}

int main(void)
{
    static const float ones[8] = { 1, 1, 1, 1, 1, 1, 1, 1 };
    static const unsigned wild[3] = { 0, 1000000000u, 0xFFFFFFFFu };
    static const int at[] = { 1000000000, -1, -1000000000, 5 };
    const char *all = "vec4(float(gl_VertexID & 1) * 4.0 - 1.0, float(gl_VertexID >> 1) * 4.0 - 1.0, 0.0, 1.0)";
    const char *out = "flat in vec4 c; out vec4 o; void main() { o = c; }";
    char vs[1000];
    GLuint f, t, p, v[3], b;
    unsigned i;
    if (!start(3, 3, 1, 64, 64)) { printf("no context\n"); return 2; }
    ALL
    glGenFramebuffers(1, &f);
    glBindFramebuffer(GL_FRAMEBUFFER, f);
    glFramebufferTexture(GL_FRAMEBUFFER, GL_COLOR_ATTACHMENT0, layers(GL_RGBA32F, GL_RGBA, GL_FLOAT, 2), 0);
    glFramebufferTexture(GL_FRAMEBUFFER, GL_DEPTH_STENCIL_ATTACHMENT, layers(GL_DEPTH24_STENCIL8, GL_DEPTH_STENCIL, GL_UNSIGNED_INT_24_8, 2), 0);
    printf("layered: 0x%x\n", glCheckFramebufferStatus(GL_FRAMEBUFFER));
    glViewport(0, 0, 8, 8);
    glClearColor(9, 9, 9, 9);
    glClear(GL_COLOR_BUFFER_BIT | GL_DEPTH_BUFFER_BIT);
    glGenVertexArrays(3, v);

    /* An attribute whose third vertex isn't in the buffer (it provokes). */
    glBindVertexArray(v[0]);
    filled(GL_ARRAY_BUFFER, ones, sizeof ones);
    glVertexAttribPointer(0, 4, GL_FLOAT, GL_FALSE, 0, (void *)0);
    glEnableVertexAttribArray(0);
    sprintf(vs, "layout(location = 0) in vec4 a; flat out vec4 c; void main() { c = a; gl_Position = %s; }", all);
    program(vs, NULL, out);
    glDrawArrays(GL_TRIANGLES, 0, 3);
    show("an attribute past its buffer");
    /* Its offset past the buffer, and near the end of all addresses. */
    glVertexAttribPointer(0, 4, GL_FLOAT, GL_FALSE, 0, (void *)100000);
    glDrawArrays(GL_TRIANGLES, 0, 3);
    show("an offset past its buffer");
    glVertexAttribPointer(0, 4, GL_FLOAT, GL_FALSE, 0, (void *)~(size_t)3);
    glDrawArrays(GL_TRIANGLES, 0, 3);
    show("an offset of -4");
    glVertexAttribPointer(0, 4, GL_FLOAT, GL_FALSE, 2147483647, (void *)20);
    glDrawArrays(GL_TRIANGLES, 0, 3);
    show("a huge stride");
    /* One an instance. */
    glVertexAttribPointer(0, 4, GL_FLOAT, GL_FALSE, 0, (void *)0);
    glVertexAttribDivisor(0, 1);
    glDrawArraysInstanced(GL_TRIANGLES, 0, 3, 5);
    show("instances past the buffer");
    glVertexAttribDivisor(0, 0);

    /* Indices that are no vertices; more indices than there are. */
    filled(GL_ELEMENT_ARRAY_BUFFER, wild, sizeof wild);
    sprintf(vs, "layout(location = 0) in vec4 a; flat out vec4 c; void main() { c = a; int i = gl_VertexID == 0 ? 0 : gl_VertexID > 0 ? 1 : 2; gl_Position = vec4(float(i & 1) * 4.0 - 1.0, float(i >> 1) * 4.0 - 1.0, 0.0, 1.0); }");
    program(vs, NULL, out);
    glDrawElements(GL_TRIANGLES, 3, GL_UNSIGNED_INT, (void *)0);
    show("wild indices");
    glDrawElementsBaseVertex(GL_TRIANGLES, 3, GL_UNSIGNED_INT, (void *)0, 2147483647);
    glClear(GL_COLOR_BUFFER_BIT | GL_DEPTH_BUFFER_BIT);
    printf("a wild base: error 0x%x\n", glGetError());
    glDrawElements(GL_TRIANGLES, 300000, GL_UNSIGNED_INT, (void *)0);
    glClear(GL_COLOR_BUFFER_BIT | GL_DEPTH_BUFFER_BIT);
    glDrawElements(GL_TRIANGLES, 3, GL_UNSIGNED_INT, (void *)4000);
    show("indices past their buffer: nothing drawn");

    /* Arrays, blocks and texels in shaders. */
    glBindVertexArray(v[1]);
    sprintf(vs, "void main() { gl_Position = %s; }", all);
    p = program(vs, NULL, "uniform int i; uniform float u[4]; layout(std140) uniform B { vec4 v[4]; } b; uniform samplerBuffer t; out vec4 o;\n"
        "void main() { float l[4] = float[4](1.0, 1.0, 1.0, 1.0); o = vec4(l[i], u[i], b.v[i].x, texelFetch(t, i).x); }");
    glUniform1fv(glGetUniformLocation(p, "u"), 4, ones);
    b = filled(GL_UNIFORM_BUFFER, ones, 16);
    glBindBufferBase(GL_UNIFORM_BUFFER, 0, b);
    glGenTextures(1, &t);
    glBindTexture(GL_TEXTURE_BUFFER, t);
    glTexBuffer(GL_TEXTURE_BUFFER, GL_R32F, b);
    for (i = 0; i < 5; i++) {
        char what[60];
        int n = i ? at[i - 1] : 0;
        glUniform1i(glGetUniformLocation(p, "i"), n);
        glDrawArrays(GL_TRIANGLES, 0, 3);
        sprintf(what, "reading [%d]", n);
        show(what);
    }
    p = program(vs, NULL, "uniform int i; out vec4 o; void main() { float a[4] = float[4](1.0, 2.0, 3.0, 4.0); a[i] = 7.0; o = vec4(a[0], a[1], a[2], a[3]); }");
    for (i = 0; i < 5; i++) {
        char what[60];
        int n = i ? at[i - 1] : 2;
        glUniform1i(glGetUniformLocation(p, "i"), n);
        glDrawArrays(GL_TRIANGLES, 0, 3);
        sprintf(what, "writing [%d]", n);
        show(what);
    }

    /* Layers there aren't, with depth and stencil tests writing. */
    glEnable(GL_DEPTH_TEST);
    glEnable(GL_STENCIL_TEST);
    glStencilOp(GL_INCR, GL_INCR, GL_INCR);
    p = program(vs, "layout(triangles) in; layout(triangle_strip, max_vertices = 3) out; uniform int i; void main() { for (int k = 0; k < 3; k++) { gl_Layer = i; gl_Position = gl_in[k].gl_Position; EmitVertex(); } }",
        "out vec4 o; void main() { o = vec4(5.0); }");
    for (i = 0; i < 4; i++) {
        glUniform1i(glGetUniformLocation(p, "i"), at[i]);
        glDrawArrays(GL_TRIANGLES, 0, 3);
        printf("layer %d: error 0x%x\n", at[i], glGetError());
    }
    show("the first layer");
    glUniform1i(glGetUniformLocation(p, "i"), 1);
    glDrawArrays(GL_TRIANGLES, 0, 3);
    show("the first layer after drawing in the second");
    /* A framebuffer without layers: gl_Layer is ignored. */
    glGenFramebuffers(1, &f);
    glBindFramebuffer(GL_FRAMEBUFFER, f);
    glFramebufferTextureLayer(GL_FRAMEBUFFER, GL_COLOR_ATTACHMENT0, layers(GL_RGBA32F, GL_RGBA, GL_FLOAT, 1), 0, 0);
    glFramebufferTextureLayer(GL_FRAMEBUFFER, GL_DEPTH_STENCIL_ATTACHMENT, layers(GL_DEPTH24_STENCIL8, GL_DEPTH_STENCIL, GL_UNSIGNED_INT_24_8, 1), 0, 0);
    glClear(GL_COLOR_BUFFER_BIT | GL_DEPTH_BUFFER_BIT);
    glUniform1i(glGetUniformLocation(p, "i"), 1000000000);
    glDrawArrays(GL_TRIANGLES, 0, 3);
    show("a layer where there are none");
    printf("all done\n");
    return 0;
}
