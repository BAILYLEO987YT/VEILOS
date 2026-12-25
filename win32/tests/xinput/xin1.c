/* xin1.exe: XInput's three DLLs, by name and by number, with no controller
 * plugged in: every slot answers ERROR_DEVICE_NOT_CONNECTED (1167).
 * `xin1 pad` expects xinput1_4's made-up controller in slot 1 (its test-pad
 * feature: build.sh). */
#include <windows.h>
#include <xinput.h>
#include <stdio.h>

typedef DWORD(WINAPI *GetStateF)(DWORD, XINPUT_STATE *);
typedef DWORD(WINAPI *SetStateF)(DWORD, XINPUT_VIBRATION *);
typedef DWORD(WINAPI *GetCapsF)(DWORD, DWORD, XINPUT_CAPABILITIES *);
typedef DWORD(WINAPI *BatteryF)(DWORD, BYTE, XINPUT_BATTERY_INFORMATION *);
typedef DWORD(WINAPI *KeyF)(DWORD, DWORD, PXINPUT_KEYSTROKE);
typedef DWORD(WINAPI *DSoundF)(DWORD, GUID *, GUID *);
typedef DWORD(WINAPI *AudioF)(DWORD, LPWSTR, UINT *, LPWSTR, UINT *);
typedef void(WINAPI *EnableF)(BOOL);

int main(int argc, char **argv)
{
    static const char *dlls[] = {"xinput1_4.dll", "xinput1_3.dll", "xinput9_1_0.dll"};
    XINPUT_STATE s;
    XINPUT_CAPABILITIES c;
    XINPUT_BATTERY_INFORMATION b;
    XINPUT_KEYSTROKE k;
    XINPUT_VIBRATION v = {1000, 40000};
    GUID g1, g2;
    DWORD i, r;
    int d;
    (void)argv;

    for (d = 0; d < 3; d++) {
        HMODULE m = LoadLibraryA(dlls[d]);
        GetStateF get = (GetStateF)GetProcAddress(m, "XInputGetState"), ex;
        SetStateF set = (SetStateF)GetProcAddress(m, "XInputSetState");
        GetCapsF caps = (GetCapsF)GetProcAddress(m, "XInputGetCapabilities");
        BatteryF bat = (BatteryF)GetProcAddress(m, "XInputGetBatteryInformation");
        KeyF key = (KeyF)GetProcAddress(m, "XInputGetKeystroke");
        DSoundF ds = (DSoundF)GetProcAddress(m, "XInputGetDSoundAudioDeviceGuids");
        AudioF audio = (AudioF)GetProcAddress(m, "XInputGetAudioDeviceIds");
        EnableF enable = (EnableF)GetProcAddress(m, "XInputEnable");
        printf("--- %s: %s\n", dlls[d], m ? "loaded" : "missing");
        if (!m) continue;
        printf("by number: %s\n", d == 2 ? "-" : GetProcAddress(m, (LPCSTR)2) == (FARPROC)get && GetProcAddress(m, (LPCSTR)3) == (FARPROC)set
            && GetProcAddress(m, (LPCSTR)4) == (FARPROC)caps && GetProcAddress(m, (LPCSTR)5) == (FARPROC)enable
            && GetProcAddress(m, (LPCSTR)7) == (FARPROC)bat && GetProcAddress(m, (LPCSTR)8) == (FARPROC)key ? "yes" : "no");
        for (i = 0; i < 5; i++) {
            printf("slot %lu: get %lu, set %lu, caps %lu", i, get(i, &s), set(i, &v), caps(i, 0, &c));
            if (bat) printf(", battery %lu", bat(i, BATTERY_DEVTYPE_GAMEPAD, &b));
            if (key) printf(", key %lu", key(i, 0, &k));
            if (ds) printf(", dsound %lu", ds(i, &g1, &g2));
            printf("\n");
        }
        printf("caps for a wheel: %lu\n", caps(0, 2, &c));
        if (key) printf("key, any slot: %lu\n", key(XUSER_INDEX_ANY, 0, &k));
        if (audio) { UINT n1 = 0, n2 = 0; printf("audio ids: %lu\n", audio(0, NULL, &n1, NULL, &n2)); }
        ex = (GetStateF)GetProcAddress(m, (LPCSTR)100);
        if (ex && d != 2) printf("number 100: %lu\n", ex(0, &s));
        if (argc > 1) {
            r = get(1, &s);
            printf("the test controller: %lu, buttons 0x%x, triggers %u %u, left %d %d, right %d %u\n", r, s.Gamepad.wButtons, s.Gamepad.bLeftTrigger,
                s.Gamepad.bRightTrigger, s.Gamepad.sThumbLX, s.Gamepad.sThumbLY, s.Gamepad.sThumbRX, (WORD)s.Gamepad.sThumbRY);
            if (ex && d != 2) { ex(1, &s); printf("with the guide button: 0x%x\n", s.Gamepad.wButtons); }
            printf("caps: %lu, type %u, buttons 0x%x\n", caps(1, XINPUT_FLAG_GAMEPAD, &c), c.Type, c.Gamepad.wButtons);
            if (enable) {
                enable(FALSE);
                get(1, &s);
                printf("disabled: buttons 0x%x, trigger %u\n", s.Gamepad.wButtons, s.Gamepad.bRightTrigger);
                enable(TRUE);
            }
        }
    }
    printf("done\n");
    return 0;
}
