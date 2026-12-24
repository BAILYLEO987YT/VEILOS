/* G6 test: OpenGL 1.2 to 2.1 in a compatibility context: GLSL 1.10 and
 * 1.20, buffer objects, cube, 3D, compressed, sRGB and depth textures,
 * combiners, sprites, two-sided stencil, blend equations. See glt.h. */
#include "glt.h"

#define F(t, n) static t n;
#define ALL \
F(PFNGLCREATESHADERPROC, glCreateShader) F(PFNGLSHADERSOURCEPROC, glShaderSource) F(PFNGLCOMPILESHADERPROC, glCompileShader) F(PFNGLGETSHADERIVPROC, glGetShaderiv) \
F(PFNGLGETSHADERINFOLOGPROC, glGetShaderInfoLog) F(PFNGLCREATEPROGRAMPROC, glCreateProgram) F(PFNGLATTACHSHADERPROC, glAttachShader) F(PFNGLLINKPROGRAMPROC, glLinkProgram) \
F(PFNGLGETPROGRAMIVPROC, glGetProgramiv) F(PFNGLGETPROGRAMINFOLOGPROC, glGetProgramInfoLog) F(PFNGLUSEPROGRAMPROC, glUseProgram) F(PFNGLGETUNIFORMLOCATIONPROC, glGetUniformLocation) \
F(PFNGLUNIFORM1FPROC, glUniform1f) F(PFNGLUNIFORM1IPROC, glUniform1i) F(PFNGLUNIFORM3FPROC, glUniform3f) F(PFNGLUNIFORM4FPROC, glUniform4f) F(PFNGLUNIFORM4FVPROC, glUniform4fv) \
F(PFNGLUNIFORMMATRIX4FVPROC, glUniformMatrix4fv) F(PFNGLUNIFORMMATRIX2X3FVPROC, glUniformMatrix2x3fv) F(PFNGLUNIFORM1IVPROC, glUniform1iv) \
F(PFNGLGETATTRIBLOCATIONPROC, glGetAttribLocation) F(PFNGLBINDATTRIBLOCATIONPROC, glBindAttribLocation) F(PFNGLVERTEXATTRIBPOINTERPROC, glVertexAttribPointer) \
F(PFNGLENABLEVERTEXATTRIBARRAYPROC, glEnableVertexAttribArray) F(PFNGLDISABLEVERTEXATTRIBARRAYPROC, glDisableVertexAttribArray) F(PFNGLVERTEXATTRIB1FPROC, glVertexAttrib1f) \
F(PFNGLVERTEXATTRIB3FPROC, glVertexAttrib3f) F(PFNGLGENBUFFERSPROC, glGenBuffers) F(PFNGLBINDBUFFERPROC, glBindBuffer) F(PFNGLBUFFERDATAPROC, glBufferData) \
F(PFNGLBUFFERSUBDATAPROC, glBufferSubData) F(PFNGLMAPBUFFERPROC, glMapBuffer) F(PFNGLUNMAPBUFFERPROC, glUnmapBuffer) F(PFNGLDELETEBUFFERSPROC, glDeleteBuffers) \
F(PFNGLACTIVETEXTUREPROC, glActiveTexture) F(PFNGLMULTITEXCOORD2FPROC, glMultiTexCoord2f) F(PFNGLTEXIMAGE3DPROC, glTexImage3D) F(PFNGLCOMPRESSEDTEXIMAGE2DPROC, glCompressedTexImage2D) \
F(PFNGLBLENDEQUATIONPROC, glBlendEquation) F(PFNGLBLENDEQUATIONSEPARATEPROC, glBlendEquationSeparate) F(PFNGLBLENDFUNCSEPARATEPROC, glBlendFuncSeparate) F(PFNGLBLENDCOLORPROC, glBlendColor) \
F(PFNGLSTENCILFUNCSEPARATEPROC, glStencilFuncSeparate) F(PFNGLSTENCILOPSEPARATEPROC, glStencilOpSeparate) F(PFNGLPOINTPARAMETERFPROC, glPointParameterf) F(PFNGLPOINTPARAMETERFVPROC, glPointParameterfv) \
F(PFNGLSECONDARYCOLOR3FPROC, glSecondaryColor3f) F(PFNGLFOGCOORDFPROC, glFogCoordf) F(PFNGLWINDOWPOS2IPROC, glWindowPos2i) F(PFNGLGENQUERIESPROC, glGenQueries) \
F(PFNGLBEGINQUERYPROC, glBeginQuery) F(PFNGLENDQUERYPROC, glEndQuery) F(PFNGLGETQUERYOBJECTUIVPROC, glGetQueryObjectuiv) F(PFNGLMULTIDRAWARRAYSPROC, glMultiDrawArrays) \
F(PFNGLGETACTIVEUNIFORMPROC, glGetActiveUniform) F(PFNGLGETUNIFORMFVPROC, glGetUniformfv) F(PFNGLLOADTRANSPOSEMATRIXFPROC, glLoadTransposeMatrixf)
ALL
#undef F
#define F(t, n) n = (t)need(#n);

static GLuint shader(GLenum kind, const char *src)
{
    GLuint s = glCreateShader(kind);
    GLint ok;
    glShaderSource(s, 1, &src, NULL);
    glCompileShader(s);
    glGetShaderiv(s, GL_COMPILE_STATUS, &ok);
    if (!ok) { char log[2000]; glGetShaderInfoLog(s, 2000, NULL, log); printf("compile: %s\n", log); }
    return s;
}
static GLuint program(const char *vs, const char *fs)
{
    GLuint p = glCreateProgram();
    GLint ok;
    if (vs) glAttachShader(p, shader(GL_VERTEX_SHADER, vs));
    if (fs) glAttachShader(p, shader(GL_FRAGMENT_SHADER, fs));
    glBindAttribLocation(p, 6, "extra");
    glLinkProgram(p);
    glGetProgramiv(p, GL_LINK_STATUS, &ok);
    if (!ok) { char log[2000]; glGetProgramInfoLog(p, 2000, NULL, log); printf("link: %s\n", log); }
    return p;
}
#define U(p, n) glGetUniformLocation(p, n)

/* A sphere as a buffer: positions (its normals too) and indices. */
static GLuint sphere_vb, sphere_ib;
static int sphere_n;
static void make_sphere(void)
{
    enum { A = 24, B = 16 };
    static float v[(A + 1) * (B + 1)][5];
    static unsigned short ix[A * B * 6];
    int i, j, k = 0;
    for (j = 0; j <= B; j++)
        for (i = 0; i <= A; i++) {
            double u = i * 6.283185307 / A, w = j * 3.141592654 / B;
            float *p = v[j * (A + 1) + i];
            p[0] = (float)(cos(u) * sin(w)); p[1] = (float)cos(w); p[2] = (float)(-sin(u) * sin(w));
            p[3] = (float)i / A; p[4] = (float)j / B;
        }
    for (j = 0; j < B; j++)
        for (i = 0; i < A; i++) {
            int a = j * (A + 1) + i, b = a + A + 1;
            ix[k++] = a; ix[k++] = b; ix[k++] = b + 1;
            ix[k++] = a; ix[k++] = b + 1; ix[k++] = a + 1;
        }
    sphere_n = k;
    glGenBuffers(1, &sphere_vb);
    glGenBuffers(1, &sphere_ib);
    glBindBuffer(GL_ARRAY_BUFFER, sphere_vb);
    glBufferData(GL_ARRAY_BUFFER, sizeof v, v, GL_STATIC_DRAW);
    glBindBuffer(GL_ELEMENT_ARRAY_BUFFER, sphere_ib);
    glBufferData(GL_ELEMENT_ARRAY_BUFFER, sizeof ix, ix, GL_STATIC_DRAW);
    glBindBuffer(GL_ARRAY_BUFFER, 0);
    glBindBuffer(GL_ELEMENT_ARRAY_BUFFER, 0);
}
static void draw_sphere(void)
{
    glBindBuffer(GL_ARRAY_BUFFER, sphere_vb);
    glBindBuffer(GL_ELEMENT_ARRAY_BUFFER, sphere_ib);
    glVertexPointer(3, GL_FLOAT, 20, (void *)0);
    glNormalPointer(GL_FLOAT, 20, (void *)0);
    glTexCoordPointer(2, GL_FLOAT, 20, (void *)12);
    glEnableClientState(GL_VERTEX_ARRAY);
    glEnableClientState(GL_NORMAL_ARRAY);
    glEnableClientState(GL_TEXTURE_COORD_ARRAY);
    glDrawElements(GL_TRIANGLES, sphere_n, GL_UNSIGNED_SHORT, (void *)0);
    glDisableClientState(GL_VERTEX_ARRAY);
    glDisableClientState(GL_NORMAL_ARRAY);
    glDisableClientState(GL_TEXTURE_COORD_ARRAY);
    glBindBuffer(GL_ARRAY_BUFFER, 0);
    glBindBuffer(GL_ELEMENT_ARRAY_BUFFER, 0);
}
static void quad(float x0, float y0, float x1, float y1, float s, float t)
{
    glBegin(GL_QUADS);
    glTexCoord2f(0, 0); glVertex2f(x0, y0);
    glTexCoord2f(s, 0); glVertex2f(x1, y0);
    glTexCoord2f(s, t); glVertex2f(x1, y1);
    glTexCoord2f(0, t); glVertex2f(x0, y1);
    glEnd();
}
static void perspective(void)
{
    glMatrixMode(GL_PROJECTION);
    glLoadIdentity();
    glFrustum(-0.5, 0.5, -0.5, 0.5, 1.0, 20.0);
    glMatrixMode(GL_MODELVIEW);
    glLoadIdentity();
    glTranslatef(0, 0, -3);
}
static GLuint tex2d(int w, int h, GLint ifmt, GLenum filter)
{
    unsigned char px[64 * 64 * 4];
    GLuint t;
    int x, y;
    for (y = 0; y < h; y++)
        for (x = 0; x < w; x++) {
            unsigned char *p = px + (y * w + x) * 4;
            p[0] = (unsigned char)(x * 255 / (w - 1)); p[1] = (unsigned char)(y * 255 / (h - 1));
            p[2] = ((x >> 1) ^ (y >> 1)) & 1 ? 220 : 40; p[3] = (unsigned char)(255 - x * 200 / w);
        }
    glGenTextures(1, &t);
    glBindTexture(GL_TEXTURE_2D, t);
    glTexParameteri(GL_TEXTURE_2D, GL_GENERATE_MIPMAP, GL_TRUE);
    glTexImage2D(GL_TEXTURE_2D, 0, ifmt, w, h, 0, GL_RGBA, GL_UNSIGNED_BYTE, px);
    glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MIN_FILTER, filter);
    glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MAG_FILTER, filter == GL_NEAREST ? GL_NEAREST : GL_LINEAR);
    return t;
}

/* -----| the panels |----- */

static void p_light(void)
{
    static GLuint p;
    if (!p) p = program(
        "#version 120\nvarying vec3 n, e; void main() { vec4 v = gl_ModelViewMatrix * gl_Vertex; e = -v.xyz; n = gl_NormalMatrix * gl_Normal; gl_Position = gl_ProjectionMatrix * v; }",
        "#version 120\nvarying vec3 n, e; uniform vec3 l; uniform vec4 kd; const float shine = 24.0;\n"
        "void main() { vec3 N = normalize(n), L = normalize(l), H = normalize(L + normalize(e)); float d = max(dot(N, L), 0.0);\n"
        "gl_FragColor = kd * (0.15 + d) + vec4(0.6) * pow(max(dot(N, H), 0.0), shine); }");
    perspective();
    glUseProgram(p);
    glUniform3f(U(p, "l"), 1, 1, 1);
    glUniform4f(U(p, "kd"), 0.2f, 0.5f, 0.9f, 1);
    glEnable(GL_DEPTH_TEST);
    draw_sphere();
}
static void p_procedural(void)
{
    static GLuint p;
    if (!p) p = program(
        "varying vec2 uv; void main() { uv = gl_MultiTexCoord0.xy; gl_Position = ftransform(); }",
        "varying vec2 uv; uniform int steps;\n"
        "float ring(vec2 c, float r) { float d = length(uv - c); float w = fwidth(d) * 1.5; return 1.0 - smoothstep(r - w, r + w, d); }\n"
        "vec3 mandel(vec2 c) { vec2 z = vec2(0.0); int n = 0; for (int i = 0; i < steps; i++) { z = vec2(z.x * z.x - z.y * z.y, 2.0 * z.x * z.y) + c; if (dot(z, z) > 4.0) break; n++; }\n"
        " float t = float(n) / float(steps); return n == steps ? vec3(0.0) : vec3(t, sqrt(t), 1.0 - t); }\n"
        "void main() { if (ring(vec2(0.5), 0.48) < 0.5) discard; vec3 c = mandel((uv - vec2(0.7, 0.5)) * 2.6); c = mix(c, vec3(1.0, 0.8, 0.2), ring(vec2(0.3, 0.75), 0.08)); gl_FragColor = vec4(c, 1.0); }");
    glUseProgram(p);
    glUniform1i(U(p, "steps"), 24);
    quad(-1, -1, 1, 1, 1, 1);
}
static void p_cube(void)
{
    static GLuint p, t;
    if (!p) {
        unsigned char px[16 * 16 * 3];
        int f, x, y;
        glGenTextures(1, &t);
        glBindTexture(GL_TEXTURE_CUBE_MAP, t);
        for (f = 0; f < 6; f++) {
            for (y = 0; y < 16; y++)
                for (x = 0; x < 16; x++) {
                    unsigned char *q = px + (y * 16 + x) * 3;
                    q[0] = (f & 1) ? 240 : 60; q[1] = (f & 2) ? 220 : (unsigned char)(x * 15); q[2] = (f & 4) ? 200 : (unsigned char)(y * 15);
                }
            glTexImage2D(GL_TEXTURE_CUBE_MAP_POSITIVE_X + f, 0, GL_RGB8, 16, 16, 0, GL_RGB, GL_UNSIGNED_BYTE, px);
        }
        glTexParameteri(GL_TEXTURE_CUBE_MAP, GL_TEXTURE_MIN_FILTER, GL_LINEAR);
        glTexParameteri(GL_TEXTURE_CUBE_MAP, GL_TEXTURE_WRAP_S, GL_CLAMP_TO_EDGE);
        glTexParameteri(GL_TEXTURE_CUBE_MAP, GL_TEXTURE_WRAP_T, GL_CLAMP_TO_EDGE);
        p = program(
            "varying vec3 r; void main() { vec4 v = gl_ModelViewMatrix * gl_Vertex; r = reflect(normalize(v.xyz), normalize(gl_NormalMatrix * gl_Normal)); gl_Position = gl_ProjectionMatrix * v; }",
            "varying vec3 r; uniform samplerCube env; void main() { gl_FragColor = textureCube(env, r); }");
    }
    glBindTexture(GL_TEXTURE_CUBE_MAP, t);
    perspective();
    glUseProgram(p);
    glEnable(GL_DEPTH_TEST);
    draw_sphere();
    /* And by fixed functions, with reflection map coordinates. */
    glUseProgram(0);
    glEnable(GL_TEXTURE_CUBE_MAP);
    glTexGeni(GL_S, GL_TEXTURE_GEN_MODE, GL_REFLECTION_MAP);
    glTexGeni(GL_T, GL_TEXTURE_GEN_MODE, GL_REFLECTION_MAP);
    glTexGeni(GL_R, GL_TEXTURE_GEN_MODE, GL_REFLECTION_MAP);
    glEnable(GL_TEXTURE_GEN_S); glEnable(GL_TEXTURE_GEN_T); glEnable(GL_TEXTURE_GEN_R);
    glTranslatef(0.75f, 0.75f, 1.0f);
    glScalef(0.3f, 0.3f, 0.3f);
    glEnable(GL_NORMALIZE);
    draw_sphere();
}
static void p_volume(void)
{
    static GLuint p, t, m;
    int i;
    static const GLenum wraps[4] = { GL_MIRRORED_REPEAT, GL_CLAMP_TO_BORDER, GL_REPEAT, GL_CLAMP_TO_EDGE };
    static const float border[4] = { 1, 0, 1, 1 };
    if (!p) {
        unsigned char px[8][8][8][4];
        int x, y, z;
        for (z = 0; z < 8; z++) for (y = 0; y < 8; y++) for (x = 0; x < 8; x++) {
            unsigned char *q = px[z][y][x];
            q[0] = x * 36; q[1] = y * 36; q[2] = z * 36; q[3] = ((x ^ y ^ z) & 1) * 255;
        }
        glGenTextures(1, &t);
        glBindTexture(GL_TEXTURE_3D, t);
        glTexImage3D(GL_TEXTURE_3D, 0, GL_RGBA8, 8, 8, 8, 0, GL_RGBA, GL_UNSIGNED_BYTE, px);
        glTexParameteri(GL_TEXTURE_3D, GL_TEXTURE_MIN_FILTER, GL_LINEAR);
        glTexParameteri(GL_TEXTURE_3D, GL_TEXTURE_WRAP_R, GL_CLAMP_TO_EDGE);
        p = program("varying vec2 u; void main() { u = gl_MultiTexCoord0.xy; gl_Position = ftransform(); }",
                    "uniform sampler3D v; varying vec2 u; void main() { vec4 c = texture3D(v, vec3(u, u.x)); gl_FragColor = vec4(c.rgb * (0.5 + 0.5 * c.a), 1.0); }");
        m = tex2d(12, 10, GL_RGBA8, GL_NEAREST);
        glTexParameterfv(GL_TEXTURE_2D, GL_TEXTURE_BORDER_COLOR, border);
    }
    glBindTexture(GL_TEXTURE_3D, t);
    glUseProgram(p);
    quad(-1, 0, 1, 1, 1, 1);
    glUseProgram(0);
    glEnable(GL_TEXTURE_2D);
    glBindTexture(GL_TEXTURE_2D, m);
    for (i = 0; i < 4; i++) {
        glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_WRAP_S, wraps[i]);
        glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_WRAP_T, wraps[i]);
        glMatrixMode(GL_TEXTURE);
        glLoadIdentity();
        glTranslatef(-0.76f, -0.76f, 0);
        glMatrixMode(GL_MODELVIEW);
        quad(-1 + i * 0.5f, -1, -0.5f + i * 0.5f, 0, 2.5f, 2.5f);
    }
    glMatrixMode(GL_TEXTURE);
    glLoadIdentity();
    glMatrixMode(GL_MODELVIEW);
}
static void p_combine(void)
{
    static GLuint a, b, n;
    static const float k[4] = { 0.3f, 0.7f, 0.5f, 0.6f };
    if (!a) {
        unsigned char px[16 * 16 * 3];
        int x, y;
        a = tex2d(16, 16, GL_RGBA8, GL_LINEAR);
        b = tex2d(8, 8, GL_RGB8, GL_NEAREST);
        for (y = 0; y < 16; y++) for (x = 0; x < 16; x++) {
            double dx = (x - 7.5) / 8, dy = (y - 7.5) / 8, z = 1 - dx * dx - dy * dy;
            z = z > 0 ? sqrt(z) : 0;
            px[(y * 16 + x) * 3] = (unsigned char)(127.5 + 127 * dx); px[(y * 16 + x) * 3 + 1] = (unsigned char)(127.5 + 127 * dy); px[(y * 16 + x) * 3 + 2] = (unsigned char)(127.5 + 127 * z);
        }
        glGenTextures(1, &n);
        glBindTexture(GL_TEXTURE_2D, n);
        glPixelStorei(GL_UNPACK_ALIGNMENT, 1);
        glTexImage2D(GL_TEXTURE_2D, 0, GL_RGB8, 16, 16, 0, GL_RGB, GL_UNSIGNED_BYTE, px);
        glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MIN_FILTER, GL_LINEAR);
    }
    glEnable(GL_TEXTURE_2D);
    glBindTexture(GL_TEXTURE_2D, a);
    glTexEnvfv(GL_TEXTURE_ENV, GL_TEXTURE_ENV_COLOR, k);
    glTexEnvi(GL_TEXTURE_ENV, GL_TEXTURE_ENV_MODE, GL_COMBINE);
    /* Interpolate the colour and the texture by the constant's alpha. */
    glTexEnvi(GL_TEXTURE_ENV, GL_COMBINE_RGB, GL_INTERPOLATE);
    glTexEnvi(GL_TEXTURE_ENV, GL_SOURCE0_RGB, GL_TEXTURE);
    glTexEnvi(GL_TEXTURE_ENV, GL_SOURCE1_RGB, GL_PRIMARY_COLOR);
    glTexEnvi(GL_TEXTURE_ENV, GL_SOURCE2_RGB, GL_CONSTANT);
    glActiveTexture(GL_TEXTURE1);
    glEnable(GL_TEXTURE_2D);
    glBindTexture(GL_TEXTURE_2D, b);
    glTexEnvi(GL_TEXTURE_ENV, GL_TEXTURE_ENV_MODE, GL_COMBINE);
    glTexEnvi(GL_TEXTURE_ENV, GL_COMBINE_RGB, GL_ADD_SIGNED);
    glTexEnvi(GL_TEXTURE_ENV, GL_SOURCE0_RGB, GL_PREVIOUS);
    glTexEnvi(GL_TEXTURE_ENV, GL_OPERAND1_RGB, GL_ONE_MINUS_SRC_COLOR);
    glTexEnvi(GL_TEXTURE_ENV, GL_SOURCE1_RGB, GL_TEXTURE);
    glActiveTexture(GL_TEXTURE2);
    glEnable(GL_TEXTURE_2D);
    glBindTexture(GL_TEXTURE_2D, b);
    glTexEnvi(GL_TEXTURE_ENV, GL_TEXTURE_ENV_MODE, GL_COMBINE);
    glTexEnvi(GL_TEXTURE_ENV, GL_COMBINE_RGB, GL_SUBTRACT);
    glTexEnvi(GL_TEXTURE_ENV, GL_SOURCE0_RGB, GL_PREVIOUS);
    glTexEnvi(GL_TEXTURE_ENV, GL_SOURCE1_RGB, GL_TEXTURE1);
    glTexEnvf(GL_TEXTURE_ENV, GL_RGB_SCALE, 2.0f);
    glBegin(GL_QUADS);
    glColor3f(1, 0.5f, 0); glMultiTexCoord2f(GL_TEXTURE0, 0, 0); glMultiTexCoord2f(GL_TEXTURE1, 0, 0); glMultiTexCoord2f(GL_TEXTURE2, 0, 0); glVertex2f(-1, -1);
    glColor3f(0, 0.5f, 1); glMultiTexCoord2f(GL_TEXTURE0, 1, 0); glMultiTexCoord2f(GL_TEXTURE1, 2, 0); glMultiTexCoord2f(GL_TEXTURE2, 2, 0); glVertex2f(1, -1);
    glColor3f(1, 1, 0); glMultiTexCoord2f(GL_TEXTURE0, 1, 1); glMultiTexCoord2f(GL_TEXTURE1, 2, 2); glMultiTexCoord2f(GL_TEXTURE2, 2, 2); glVertex2f(1, 0);
    glColor3f(0, 1, 0); glMultiTexCoord2f(GL_TEXTURE0, 0, 1); glMultiTexCoord2f(GL_TEXTURE1, 0, 2); glMultiTexCoord2f(GL_TEXTURE2, 0, 2); glVertex2f(-1, 0);
    glEnd();
    glDisable(GL_TEXTURE_2D);
    glTexEnvf(GL_TEXTURE_ENV, GL_RGB_SCALE, 1.0f);
    glActiveTexture(GL_TEXTURE1);
    glDisable(GL_TEXTURE_2D);
    glActiveTexture(GL_TEXTURE0);
    /* A normal map lit by GL_DOT3_RGB. */
    glBindTexture(GL_TEXTURE_2D, n);
    glTexEnvi(GL_TEXTURE_ENV, GL_COMBINE_RGB, GL_DOT3_RGB);
    glColor3f(0.8f, 0.8f, 0.7f);
    quad(-0.5f, 0, 0.5f, 1, 1, 1);
}
static void p_fixed(void)
{
    static GLuint t;
    static const float at[3] = { 0.2f, 0, 0.004f }, fc[4] = { 0.1f, 0.2f, 0.4f, 1 }, black[4] = { 0, 0, 0, 1 }, white[4] = { 1, 1, 1, 1 };
    int i;
    if (!t) t = tex2d(16, 16, GL_RGBA8, GL_LINEAR);
    perspective();
    /* Sprites that shrink with distance: far off, where the distance is as
     * good as the depth, which GL lets an implementation use instead. */
    glMatrixMode(GL_PROJECTION);
    glLoadIdentity();
    glOrtho(-1.5, 1.5, -1.5, 1.5, 1, 100);
    glMatrixMode(GL_MODELVIEW);
    glEnable(GL_POINT_SPRITE);
    glTexEnvi(GL_POINT_SPRITE, GL_COORD_REPLACE, GL_TRUE);
    glPointParameterfv(GL_POINT_DISTANCE_ATTENUATION, at);
    glPointSize(24);
    glEnable(GL_TEXTURE_2D);
    glBindTexture(GL_TEXTURE_2D, t);
    glEnable(GL_DEPTH_TEST);
    glBegin(GL_POINTS);
    for (i = 0; i < 6; i++) {
        glColor3f(1, 1 - i * 0.12f, 0.4f + i * 0.1f);
        glVertex3f(-1.2f + i * 0.4f, 0.9f - i * 0.08f, -20.0f - i * 9.0f);
    }
    glEnd();
    glDisable(GL_POINT_SPRITE);
    perspective();
    /* Fog from fog coordinates, the secondary colour added. */
    glEnable(GL_FOG);
    glFogi(GL_FOG_COORD_SRC, GL_FOG_COORD);
    glFogi(GL_FOG_MODE, GL_LINEAR);
    glFogfv(GL_FOG_COLOR, fc);
    glFogf(GL_FOG_START, 0);
    glFogf(GL_FOG_END, 1);
    glEnable(GL_COLOR_SUM);
    glColor3f(0.7f, 0.7f, 0.7f);
    glBegin(GL_QUADS);
    glSecondaryColor3f(0, 0, 0); glFogCoordf(0); glTexCoord2f(0, 0); glVertex2f(-1.4f, -1.4f);
    glSecondaryColor3f(0.6f, 0, 0); glFogCoordf(0.2f); glTexCoord2f(1, 0); glVertex2f(0, -1.4f);
    glSecondaryColor3f(0, 0.6f, 0); glFogCoordf(1); glTexCoord2f(1, 1); glVertex2f(0, 0.2f);
    glSecondaryColor3f(0, 0, 0); glFogCoordf(0.5f); glTexCoord2f(0, 1); glVertex2f(-1.4f, 0.2f);
    glEnd();
    glDisable(GL_FOG);
    glDisable(GL_COLOR_SUM);
    /* A lit, textured sphere whose highlight stays white. */
    glEnable(GL_LIGHTING);
    glEnable(GL_LIGHT0);
    glEnable(GL_RESCALE_NORMAL);
    glLightModeli(GL_LIGHT_MODEL_COLOR_CONTROL, GL_SEPARATE_SPECULAR_COLOR);
    glLightfv(GL_LIGHT0, GL_AMBIENT, black);
    glMaterialfv(GL_FRONT, GL_SPECULAR, white);
    glMaterialf(GL_FRONT, GL_SHININESS, 40);
    glTranslatef(0.75f, -0.6f, 0);
    glScalef(0.7f, 0.7f, 0.7f);
    draw_sphere();
}
static void p_shadow(void)
{
    static GLuint p, t;
    static const float bias[16] = { 0.5f, 0, 0, 0.5f, 0, 0.5f, 0, 0.5f, 0, 0, 0.5f, 0.5f, 0, 0, 0, 1 };
    if (!t) {
        glGenTextures(1, &t);
        glBindTexture(GL_TEXTURE_2D, t);
        glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MIN_FILTER, GL_NEAREST);
        glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MAG_FILTER, GL_NEAREST);
        glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_WRAP_S, GL_CLAMP_TO_EDGE);
        glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_WRAP_T, GL_CLAMP_TO_EDGE);
        p = program("varying vec4 sc; void main() { sc = gl_TextureMatrix[0] * gl_Vertex; gl_FrontColor = gl_Color; gl_Position = ftransform(); }",
                    "uniform sampler2DShadow m; varying vec4 sc; void main() { gl_FragColor = vec4(gl_Color.rgb * (0.3 + 0.7 * shadow2DProj(m, sc).r), 1.0); }");
    }
    glBindTexture(GL_TEXTURE_2D, t);
    /* The scene from the light into depth, copied to the texture. */
    glEnable(GL_DEPTH_TEST);
    glMatrixMode(GL_PROJECTION);
    glLoadIdentity();
    glOrtho(-2, 2, -2, 2, 0, 8);
    glMatrixMode(GL_MODELVIEW);
    glLoadIdentity();
    glTranslatef(0, 0, -4);
    glRotatef(50, 1, 0.4f, 0);
    glColor3f(1, 0.6f, 0.2f);
    draw_sphere();
    glCopyTexImage2D(GL_TEXTURE_2D, 0, GL_DEPTH_COMPONENT24, cur_x, cur_y, P, P, 0);
    glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_COMPARE_MODE, GL_COMPARE_R_TO_TEXTURE);
    glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_COMPARE_FUNC, GL_LEQUAL);
    glClear(GL_COLOR_BUFFER_BIT | GL_DEPTH_BUFFER_BIT);
    glMatrixMode(GL_TEXTURE);
    glLoadTransposeMatrixf(bias);
    glTranslatef(0, 0, -0.02f);
    glOrtho(-2, 2, -2, 2, 0, 8);
    glTranslatef(0, 0, -4);
    glRotatef(50, 1, 0.4f, 0);
    perspective();
    glTranslatef(0, -0.2f, -1.2f);
    glRotatef(20, 1, 0, 0);
    /* (The texture matrix takes object coordinates.) */
    glUseProgram(p);
    draw_sphere();
    glColor3f(0.8f, 0.8f, 0.9f);
    glBegin(GL_QUADS);
    glVertex3f(-3, -1.05f, 2); glVertex3f(3, -1.05f, 2); glVertex3f(3, -1.05f, -3); glVertex3f(-3, -1.05f, -3);
    glEnd();
    glUseProgram(0);
    glMatrixMode(GL_TEXTURE);
    glLoadIdentity();
    glMatrixMode(GL_MODELVIEW);
}
static void p_blend(void)
{
    int i;
    static const GLenum eq[6] = { GL_FUNC_ADD, GL_FUNC_SUBTRACT, GL_FUNC_REVERSE_SUBTRACT, GL_MIN, GL_MAX, GL_FUNC_ADD };
    /* Depth-fail counting: front faces up, back faces down. */
    glEnable(GL_STENCIL_TEST);
    glClear(GL_STENCIL_BUFFER_BIT);
    perspective();
    glStencilFuncSeparate(GL_FRONT_AND_BACK, GL_ALWAYS, 0, 0xFF);
    glStencilOpSeparate(GL_FRONT, GL_KEEP, GL_KEEP, GL_INCR_WRAP);
    glStencilOpSeparate(GL_BACK, GL_KEEP, GL_KEEP, GL_DECR_WRAP);
    glColorMask(0, 0, 0, 0);
    glPushMatrix();
    glTranslatef(0.3f, 0, 0);
    draw_sphere();
    glPopMatrix();
    glCullFace(GL_BACK);
    glEnable(GL_CULL_FACE);
    glTranslatef(-0.5f, 0.3f, 0);
    draw_sphere();
    glDisable(GL_CULL_FACE);
    glColorMask(1, 1, 1, 1);
    glLoadIdentity();
    glMatrixMode(GL_PROJECTION);
    glLoadIdentity();
    glMatrixMode(GL_MODELVIEW);
    glStencilOp(GL_KEEP, GL_KEEP, GL_KEEP);
    glStencilFunc(GL_EQUAL, 1, 0xFF);
    glColor3f(0.3f, 0.6f, 0.3f);
    quad(-1, -1, 1, 1, 1, 1);
    glDisable(GL_STENCIL_TEST);
    glEnable(GL_BLEND);
    glBlendColor(0.9f, 0.3f, 0.5f, 0.25f);
    for (i = 0; i < 6; i++) {
        glBlendEquation(eq[i]);
        if (i == 5) glBlendFuncSeparate(GL_CONSTANT_COLOR, GL_ONE_MINUS_CONSTANT_ALPHA, GL_ONE, GL_ZERO); else glBlendFunc(GL_SRC_ALPHA, GL_ONE);
        glColor4f(0.5f, 0.8f, 0.2f, 0.7f);
        quad(-0.95f + i * 0.32f, -0.8f, -0.68f + i * 0.32f, 0.8f, 1, 1);
    }
    glBlendEquation(GL_FUNC_ADD);
}
static void p_uniforms(void)
{
    static GLuint p, vb;
    static const float m[6] = { 0.9f, 0, 0.1f, 0, 0.9f, 0.5f }, cs[4][4] = { { 1, 0, 0, 1 }, { 0, 1, 0, 1 }, { 0, 0, 1, 1 }, { 1, 1, 0, 1 } };
    static const float v[] = { -1, -1, 0, 1, -1, 1, 1, 1, 2, -1, 1, 3 };
    static const int flags[3] = { 1, 0, 1 };
    float *w;
    if (!p) {
        p = program(
            "#version 120\nattribute vec2 pos; attribute float which; attribute vec3 extra; uniform mat2x3 m; uniform vec4 cs[4]; struct S { float a; vec4 b[2]; }; uniform S s; varying vec4 c; varying vec3 ex;\n"
            "void main() { vec3 q = m * pos; gl_Position = vec4(q.xy, 0.0, 1.0); c = cs[int(which)] * s.a + s.b[1]; ex = extra * q.z; }",
            "#version 120\nvarying vec4 c; varying vec3 ex; uniform bool f[3]; float g[3] = float[3](0.25, 0.5, 0.75);\n"
            "void main() { vec4 o = c; for (int i = 0; i < f.length(); i++) if (f[i]) o.rgb = mix(o.rgb, ex, g[i] * 0.4); mat3 k = mat3(0.5) + matrixCompMult(mat3(0.5), mat3(1.0)); gl_FragColor = vec4(transpose(k) * o.rgb, 1.0); }");
        glGenBuffers(1, &vb);
    }
    glUseProgram(p);
    glBindBuffer(GL_ARRAY_BUFFER, vb);
    glBufferData(GL_ARRAY_BUFFER, sizeof v, NULL, GL_DYNAMIC_DRAW);
    w = glMapBuffer(GL_ARRAY_BUFFER, GL_WRITE_ONLY);
    memcpy(w, v, sizeof v);
    glUnmapBuffer(GL_ARRAY_BUFFER);
    glUniformMatrix2x3fv(U(p, "m"), 1, GL_FALSE, m);
    glUniform4fv(U(p, "cs"), 4, cs[0]);
    glUniform1f(U(p, "s.a"), 0.8f);
    glUniform4f(U(p, "s.b[1]"), 0.1f, 0.1f, 0.2f, 0);
    glUniform1iv(U(p, "f"), 3, flags);
    glVertexAttribPointer(glGetAttribLocation(p, "pos"), 2, GL_FLOAT, 0, 12, (void *)0);
    glVertexAttribPointer(glGetAttribLocation(p, "which"), 1, GL_FLOAT, 0, 12, (void *)8);
    glEnableVertexAttribArray(glGetAttribLocation(p, "pos"));
    glEnableVertexAttribArray(glGetAttribLocation(p, "which"));
    glVertexAttrib3f(6, 0.9f, 0.4f, 0.8f);
    glDrawArrays(GL_TRIANGLE_FAN, 0, 4);
    glDisableVertexAttribArray(glGetAttribLocation(p, "pos"));
    glDisableVertexAttribArray(glGetAttribLocation(p, "which"));
    glBindBuffer(GL_ARRAY_BUFFER, 0);
}
static void p_vtf(void)
{
    static GLuint p, t;
    int i, k;
    if (!p) {
        t = tex2d(32, 32, GL_RGBA8, GL_NEAREST);
        glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MIN_FILTER, GL_NEAREST);
        p = program(
            "uniform sampler2D h; uniform mat4 bones[3]; varying vec4 c; void main() { vec4 x = texture2DLod(h, gl_Vertex.xy * 0.5 + 0.5, 0.0); c = x;\n"
            "gl_Position = bones[int(gl_MultiTexCoord0.x)] * vec4(gl_Vertex.xy, x.b * 0.2, 1.0); gl_PointSize = 1.0 + 6.0 * x.r; }",
            "varying vec4 c; void main() { gl_FragColor = vec4(c.rg, 1.0 - c.r, 1.0); }");
    }
    glBindTexture(GL_TEXTURE_2D, t);
    glUseProgram(p);
    for (k = 0; k < 3; k++) {
        float m[16] = { 0.8f, 0, 0, 0, 0, 0.8f, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1 };
        char name[16];
        double a = k * 0.35;
        m[0] = (float)(0.8 * cos(a)); m[1] = (float)(0.8 * sin(a)); m[4] = -m[1]; m[5] = m[0];
        sprintf(name, "bones[%d]", k);
        glUniformMatrix4fv(U(p, name), 1, GL_FALSE, m);
    }
    glEnable(GL_VERTEX_PROGRAM_POINT_SIZE);
    glBegin(GL_POINTS);
    for (i = 0; i < 64; i++) {
        glTexCoord2f((float)(i % 3), 0);
        glVertex2f((i % 8) / 4.0f - 0.873f, (i / 8) / 4.0f - 0.871f);
    }
    glEnd();
    glDisable(GL_VERTEX_PROGRAM_POINT_SIZE);
}
static void p_formats(void)
{
    static GLuint t[4];
    /* DXT1, DXT3 and DXT5 blocks. */
    static const unsigned char dxt1[8] = { 0x00, 0xF8, 0x1F, 0x00, 0xE4, 0x4E, 0x1B, 0xB1 };
    static const unsigned char dxt3[16] = { 0x0F, 0x8F, 0xF0, 0x73, 0xAA, 0x55, 0xFF, 0x00, 0xE0, 0x07, 0x00, 0xF8, 0x1B, 0xE4, 0x55, 0xAA };
    static const unsigned char dxt5[16] = { 0xF0, 0x20, 0x88, 0xC6, 0xFA, 0x49, 0x92, 0x24, 0xFF, 0xFF, 0x10, 0x04, 0x72, 0x8D, 0xD8, 0x27 };
    int i;
    if (!t[0]) {
        glGenTextures(3, t);
        for (i = 0; i < 3; i++) {
            glBindTexture(GL_TEXTURE_2D, t[i]);
            glCompressedTexImage2D(GL_TEXTURE_2D, 0, i == 0 ? 0x83F1 : i == 1 ? 0x83F2 : 0x83F3, 4, 4, 0, i ? 16 : 8, i == 0 ? dxt1 : i == 1 ? dxt3 : dxt5);
            glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MIN_FILTER, GL_NEAREST);
            glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MAG_FILTER, GL_NEAREST);
        }
        t[3] = tex2d(32, 32, 0x8C43, GL_LINEAR_MIPMAP_LINEAR);
    }
    glEnable(GL_TEXTURE_2D);
    glEnable(GL_BLEND);
    glBlendFunc(GL_SRC_ALPHA, GL_ONE_MINUS_SRC_ALPHA);
    for (i = 0; i < 3; i++) {
        glBindTexture(GL_TEXTURE_2D, t[i]);
        quad(-1 + i * 0.67f, 0.05f, -0.4f + i * 0.67f, 1, 1, 1);
    }
    glDisable(GL_BLEND);
    glBindTexture(GL_TEXTURE_2D, t[3]);
    quad(-1, -1, 0, 0, 1, 1);
    quad(0.05f, -1, 1, 0, 4, 4);
}
static void p_mixed(void)
{
    static GLuint p, list;
    static const GLint first[3] = { 0, 3, 6 };
    static const GLsizei count[3] = { 3, 3, 4 };
    static const float v[] = { -0.9f, 0.1f, -0.5f, 0.9f, -0.1f, 0.1f,  0.1f, 0.1f, 0.9f, 0.1f, 0.5f, 0.9f,  -0.9f, -0.9f, -0.2f, -0.9f, -0.2f, -0.2f, -0.9f, -0.2f };
    if (!p) {
        p = program("void main() { gl_Position = ftransform(); gl_FrontColor = vec4(0.2, 0.7, 0.9, 1.0); gl_BackColor = vec4(0.9, 0.5, 0.1, 1.0); gl_FrontSecondaryColor = gl_BackSecondaryColor = vec4(0.0); }",
                    "void main() { gl_FragColor = gl_Color * (gl_FrontFacing ? 1.0 : 0.8) + vec4(0.0, 0.0, 0.002 * mod(gl_FragCoord.x, 8.0) * 8.0, 0.0); }");
        list = glGenLists(1);
        glNewList(list, GL_COMPILE);
        glUseProgram(p);
        glEnable(GL_VERTEX_PROGRAM_TWO_SIDE);
        glVertexPointer(2, GL_FLOAT, 0, v);
        glEnableClientState(GL_VERTEX_ARRAY);
        glDrawArrays(GL_TRIANGLES, 0, 6);
        glUseProgram(0);
        glDisable(GL_VERTEX_PROGRAM_TWO_SIDE);
        glEndList();
    }
    glVertexPointer(2, GL_FLOAT, 0, v);
    glEnableClientState(GL_VERTEX_ARRAY);
    glCallList(list);
    glColor3f(1, 1, 1);
    glPolygonMode(GL_FRONT_AND_BACK, GL_LINE);
    glTranslatef(0.031f, -0.043f, 0);
    glUseProgram(p);
    glMultiDrawArrays(GL_POLYGON, first, count, 3);
    glUseProgram(0);
    glPolygonMode(GL_FRONT_AND_BACK, GL_FILL);
    glDisableClientState(GL_VERTEX_ARRAY);
    /* User clip planes through gl_ClipVertex's stand-in, and glWindowPos. */
    {
        static const double eq[4] = { 1, 0.5, 0, -0.4 };
        glClipPlane(GL_CLIP_PLANE0, eq);
        glEnable(GL_CLIP_PLANE0);
        glEnable(GL_COLOR_SUM);
        glSecondaryColor3f(0.3f, 0, 0);
        glColor3f(0.2f, 0.8f, 0.2f);
        quad(0.05f, -0.9f, 0.9f, -0.1f, 1, 1);
        glDisable(GL_CLIP_PLANE0);
        glDisable(GL_COLOR_SUM);
    }
}

/* A fan of lines, the last ones through a program. */
static void fan(float cx, float cy, float r, GLuint p)
{
    int i;
    glBegin(GL_LINES);
    for (i = 0; i < 12; i++) {
        float a = i * 0.5236f + 0.13f;
        glColor4f(1, 0.4f + i * 0.05f, 0.3f, 1);
        glVertex2f(cx + cosf(a) * r * 0.2f, cy + sinf(a) * r * 0.2f);
        glVertex2f(cx + cosf(a) * r, cy + sinf(a) * r);
    }
    glEnd();
    glUseProgram(p);
    glBegin(GL_LINE_LOOP);
    for (i = 0; i < 9; i++) {
        glColor4f(0.3f, 0.9f, 0.4f + i * 0.06f, 1);
        glVertex2f(cx + cosf(i * 0.698f) * r * 1.08f, cy + sinf(i * 0.698f) * r * 1.08f);
    }
    glEnd();
    glUseProgram(0);
}
static GLuint plain_color(void)
{
    static GLuint p;
    if (!p) p = program("void main() { gl_FrontColor = gl_Color; gl_Position = ftransform(); }", "void main() { gl_FragColor = gl_Color; }");
    return p;
}
static void p_smooth(void)
{
    int i;
    glEnable(GL_BLEND);
    glBlendFunc(GL_SRC_ALPHA, GL_ONE_MINUS_SRC_ALPHA);
    glEnable(GL_LINE_SMOOTH);
    glLineWidth(1);
    fan(-0.5f, 0.5f, 0.42f, plain_color());
    glLineWidth(3.5f);
    fan(0.5f, 0.5f, 0.42f, plain_color());
}
/* Points and triangles, antialiased, by the light they give together. (Not
 * against Mesa's pixels: its software renderer gives a smooth point's
 * middle full alpha whatever its colour, and fails the first of these.) */
static double light(void)
{
    static unsigned char px[P * P * 4];
    double s = 0;
    int i;
    glReadPixels(0, 0, P, P, GL_RGBA, GL_UNSIGNED_BYTE, px);
    for (i = 0; i < P * P; i++) s += px[i * 4] / 255.0;
    glClear(GL_COLOR_BUFFER_BIT);
    return s;
}
static void covered(void)
{
    double a;
    glViewport(0, 0, P, P);
    glClearColor(0, 0, 0, 1);
    glClear(GL_COLOR_BUFFER_BIT);
    glColor4f(1, 1, 1, 0.5f);
    glEnable(GL_BLEND);
    glBlendFunc(GL_SRC_ALPHA, GL_ONE);
    glEnable(GL_POINT_SMOOTH);
    glPointSize(9.6f);
    glBegin(GL_POINTS); glVertex2f(0.013f, 0.027f); glEnd();
    a = light();
    printf("a smooth point: %s\n", fabs(a - 0.5 * 3.14159 * 4.8 * 4.8) < 0.8 ? "covers what it should" : "wrong");
    glDisable(GL_POINT_SMOOTH);
    glEnable(GL_POLYGON_SMOOTH);
    glBegin(GL_TRIANGLES); glVertex2f(-0.713f, -0.611f); glVertex2f(0.829f, -0.237f); glVertex2f(-0.131f, 0.777f); glEnd();
    a = light();
    printf("a smooth triangle: %s\n", fabs(a - 128 / 255.0 * 0.5 * (1.542 * 1.388 - 0.582 * 0.374) * 48 * 48) < 4 ? "covers what it should" : "wrong");
    glDisable(GL_POLYGON_SMOOTH);
    glDisable(GL_BLEND);
}
static void p_stipple(void)
{
    glEnable(GL_LINE_STIPPLE);
    glLineStipple(1, 0x0F0F);
    fan(-0.5f, 0.5f, 0.42f, plain_color());
    glLineStipple(3, 0x2727);
    glLineWidth(3);
    glUseProgram(plain_color());
    fan(0.5f, 0.5f, 0.42f, plain_color());
    glLineWidth(1);
    glLineStipple(2, 0x3333);
    glPolygonMode(GL_FRONT_AND_BACK, GL_LINE);
    glUseProgram(plain_color());
    glColor3f(1, 1, 0.5f);
    glRectf(-0.9f, -0.9f, -0.1f, -0.2f);
    glUseProgram(0);
    glRectf(0.1f, -0.9f, 0.9f, -0.2f);
}

static Panel panels[] = {
    { "per-pixel lighting", p_light }, { "loops and derivatives", p_procedural }, { "cube maps", p_cube }, { "3D textures and wrapping", p_volume },
    { "combiners", p_combine }, { "sprites, fog and highlights", p_fixed }, { "shadow map", p_shadow }, { "stencil and blending", p_blend },
    { "uniforms and attributes", p_uniforms }, { "vertex textures and bones", p_vtf }, { "compressed and sRGB", p_formats }, { "lists and sides", p_mixed },
    { "smooth lines", p_smooth }, { "stippled lines", p_stipple },
};

static void begin(int n, int x, int y)
{
    (void)n;
    glPopAttrib();
    glPushAttrib(GL_ALL_ATTRIB_BITS);
    glUseProgram(0);
    glViewport(x, y, P, P);
    glScissor(x, y, P, P);
    glEnable(GL_SCISSOR_TEST);
    glClearColor(0.1f + n * 0.01f, 0.12f, 0.16f, 1);
    glClear(GL_COLOR_BUFFER_BIT | GL_DEPTH_BUFFER_BIT | GL_STENCIL_BUFFER_BIT);
    glMatrixMode(GL_PROJECTION);
    glLoadIdentity();
    glMatrixMode(GL_MODELVIEW);
    glLoadIdentity();
}
static void finish(unsigned char *out)
{
    glPopAttrib();
    glPixelStorei(GL_PACK_ALIGNMENT, 1);
    glReadPixels(0, 0, W, H, GL_RGB, GL_UNSIGNED_BYTE, out);
}

static void compile_error(const char *what, const char *src, const char *name)
{
    GLuint s = glCreateShader(GL_FRAGMENT_SHADER);
    GLint ok;
    char log[2000] = "";
    glShaderSource(s, 1, &src, NULL);
    glCompileShader(s);
    glGetShaderiv(s, GL_COMPILE_STATUS, &ok);
    glGetShaderInfoLog(s, 2000, NULL, log);
    printf("%s: %s, the log names it: %s\n", what, ok ? "compiles" : "refused", strstr(log, name) ? "yes" : "no");
}

int main(int argc, char **argv)
{
    char path[MAX_PATH];
    int major = 0, minor = 0, r;
    GLuint q, n, prog;
    GLint i, size, len;
    GLenum type;
    char name[64];
    float f[4];
    if (!start(0, 0, 0, 4 * P, 4 * P)) { printf("no context\n"); return 2; }
    sscanf((const char *)glGetString(GL_VERSION), "%d.%d", &major, &minor);
    printf("version at least 2.1: %s\n", major * 10 + minor >= 21 ? "yes" : "no");
    if (major * 10 + minor < 21) return 2;
    ALL
    sscanf((const char *)glGetString(GL_SHADING_LANGUAGE_VERSION), "%d.%d", &major, &minor);
    printf("GLSL at least 1.20: %s\n", major * 100 + minor >= 120 ? "yes" : "no");
    compile_error("an undeclared name", "void main() { gl_FragColor = vec4(nothing); }", "nothing");
    compile_error("a syntax error", "void main() { gl_FragColor = vec4(1.0) }", ":1");
    compile_error("a wrong type", "#version 110\nuniform vec3 v; void main() { gl_FragColor = v; }", "vec3");
    compile_error("a missing function", "void main() { gl_FragColor = frobnicate(1.0); }", "frobnicate");
    prog = glCreateProgram();
    {
        const char *vs = "varying vec3 a; void main() { gl_Position = vec4(a = vec3(0.0), 1.0); }", *fs = "varying vec2 a; void main() { gl_FragColor = a.xyxy; }";
        glAttachShader(prog, shader(GL_VERTEX_SHADER, vs));
        glAttachShader(prog, shader(GL_FRAGMENT_SHADER, fs));
        glLinkProgram(prog);
        glGetProgramiv(prog, GL_LINK_STATUS, &i);
        printf("varyings that differ: %s\n", i ? "link" : "refused");
    }
    glUseProgram(prog);
    printf("using it: 0x%x\n", glGetError());
    prog = program("uniform mat4 m; uniform vec3 v[3]; void main() { gl_Position = m * gl_Vertex + vec4(v[0] + v[2], 0.0); }", "uniform vec4 col; void main() { gl_FragColor = col; }");
    glGetProgramiv(prog, GL_ACTIVE_UNIFORMS, &i);
    printf("active uniforms: %d\n", i);
    while (i-- > 0) {
        glGetActiveUniform(prog, i, sizeof name, &len, &size, &type, name);
        if (!strncmp(name, "v", 1)) printf("%s: length %d, %d of 0x%x\n", name, len, size, type);
    }
    glUseProgram(prog);
    glUniform4f(U(prog, "col"), 0.25f, 0.5f, 0.75f, 1);
    glGetUniformfv(prog, U(prog, "col"), f);
    printf("a uniform read back: %.2f %.2f %.2f %.2f\n", f[0], f[1], f[2], f[3]);
    glUniform1f(U(prog, "col"), 1);
    printf("the wrong glUniform: 0x%x\n", glGetError());
    glUniform1f(-1, 1);
    printf("location -1: 0x%x\n", glGetError());
    glUseProgram(0);
    /* An occlusion query on a rectangle of known size. */
    glViewport(0, 0, P, P);
    glGenQueries(1, &q);
    glBeginQuery(GL_SAMPLES_PASSED, q);
    glRectf(-0.5f, -0.5f, 0.5f, 0.25f);
    glEndQuery(GL_SAMPLES_PASSED);
    glGetQueryObjectuiv(q, GL_QUERY_RESULT, &n);
    printf("samples passed: %u\n", n);
    /* A pixel buffer. */
    {
        GLuint b;
        unsigned char *p;
        glGenBuffers(1, &b);
        glBindBuffer(GL_PIXEL_PACK_BUFFER, b);
        glBufferData(GL_PIXEL_PACK_BUFFER, 16, NULL, GL_STREAM_READ);
        glReadPixels(P / 2, P / 2, 2, 2, GL_BGRA, GL_UNSIGNED_INT_8_8_8_8_REV, (void *)0);
        p = glMapBuffer(GL_PIXEL_PACK_BUFFER, GL_READ_ONLY);
        printf("through a pixel buffer: %d %d %d\n", p[0], p[1], p[2]);
        glUnmapBuffer(GL_PIXEL_PACK_BUFFER);
        glReadPixels(0, 0, 3, 2, GL_BGRA, GL_UNSIGNED_BYTE, (void *)0);
        printf("past its end: 0x%x\n", glGetError());
        glBindBuffer(GL_PIXEL_PACK_BUFFER, 0);
        glDeleteBuffers(1, &b);
    }
    covered();
    printf("errors left: 0x%x\n", glGetError());
    make_sphere();
    glPushAttrib(GL_ALL_ATTRIB_BITS);
    r = run(argc, argv, beside(path, argv[0], "gl4.ref"), panels, 14, 4, begin, finish);
    SwapBuffers(dc);
    printf("errors at the end: 0x%x\n", glGetError());
    return r;
}
