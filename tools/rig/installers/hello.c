/* What the test installers install: it says that it ran, and ends with 7. */
__declspec(dllimport) void *GetStdHandle(unsigned);
__declspec(dllimport) int WriteFile(void *, const void *, unsigned, unsigned *, void *);
__declspec(dllimport) void ExitProcess(unsigned);

void start(void) {
    unsigned n;
    WriteFile(GetStdHandle((unsigned)-11), "hello: ran\r\n", 12, &n, 0);
    ExitProcess(7);
}
