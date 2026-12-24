/* compile.exe FILE ENTRY PROFILE OUT.h NAME [effect-flags [DEFINE]]: a shader
 * or (entry "-") an effect through Microsoft's d3dcompiler_47.dll, written as
 * a C array. fxc.exe by another name: the DLL runs under Wine, and is not
 * part of this repository. */
#define COBJMACROS
#include <windows.h>
#include <d3dcompiler.h>
#include <stdio.h>
#include <stdlib.h>

int main(int argc, char **argv)
{
    static char text[1 << 20];
    HMODULE dll = LoadLibraryA("d3dcompiler_47.dll");
    pD3DCompile compile = dll ? (pD3DCompile)(void *)GetProcAddress(dll, "D3DCompile") : NULL;
    D3D_SHADER_MACRO define[2] = {{0}};
    ID3DBlob *code = NULL, *errors = NULL;
    const unsigned char *b;
    size_t n, i;
    HRESULT r;
    FILE *f;
    if (argc < 6 || !compile || !(f = fopen(argv[1], "rb"))) { fprintf(stderr, "usage: compile FILE ENTRY PROFILE OUT NAME [FLAGS [DEFINE]]\n"); return 2; }
    n = fread(text, 1, sizeof text, f);
    fclose(f);
    if (argc > 7) { define[0].Name = argv[7]; define[0].Definition = "1"; }
    r = compile(text, n, argv[1], define, NULL, argv[2][0] == '-' ? NULL : argv[2], argv[3], 0, argc > 6 ? strtoul(argv[6], NULL, 0) : 0, &code, &errors);
    if (FAILED(r)) { fprintf(stderr, "%s: 0x%lx\n%s\n", argv[1], (unsigned long)r, errors ? (char *)errors->lpVtbl->GetBufferPointer(errors) : ""); return 1; }
    if (!(f = fopen(argv[4], "w"))) return 1;
    b = code->lpVtbl->GetBufferPointer(code);
    fprintf(f, "const unsigned char %s[] = {", argv[5]);
    for (i = 0; i < code->lpVtbl->GetBufferSize(code); i++) fprintf(f, "%s%d,", i % 32 ? "" : "\n", b[i]);
    fprintf(f, "\n};\n");
    return fclose(f) != 0;
}
