/* msiexec.exe: Windows Installer's program. All of it is in msi.dll. */
__declspec(dllimport) unsigned VeilMsiExec(const unsigned short *line);
__declspec(dllimport) const unsigned short *GetCommandLineW(void);
__declspec(dllimport) void ExitProcess(unsigned code);

void start(void) {
    ExitProcess(VeilMsiExec(GetCommandLineW()));
}
