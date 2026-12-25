/* The entry point of a test program (build_linux.sh --crate); see crt.c. */
typedef void (*PVFV)(void); typedef int (*PIFV)(void);
extern PIFV __xi_a, __xi_z;
extern PVFV __xc_a, __xc_z;
int main(int argc, char **argv);
__declspec(dllimport) __declspec(noreturn) void ExitProcess(unsigned);

/* Named by Rust's panic machinery; these are built to abort instead. */
const void *type_info_vftable[1] __asm__("??_7type_info@@6B@");

void mainCRTStartup(void) {
    for (PIFV *f = &__xi_a; f < &__xi_z; f++) if (*f && (*f)()) ExitProcess(255);
    for (PVFV *f = &__xc_a; f < &__xc_z; f++) if (*f) (*f)();
    ExitProcess((unsigned)main(0, 0));
}
