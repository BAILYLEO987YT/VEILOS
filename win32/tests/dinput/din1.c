/* din1.exe: DirectInput 8 and its predecessors, the parts that need no
 * input: creation, versions, enumeration, capabilities, properties, data
 * formats, cooperative levels, what each call answers when it can't.
 * din2.exe has the input. Prints results only; build.sh says what they were
 * compared with. */
#define DIRECTINPUT_VERSION 0x0800
#define COBJMACROS
#define INITGUID
#include <windows.h>
#include <dinput.h>
#include <stdio.h>

typedef HRESULT(WINAPI *CreateExF)(HINSTANCE, DWORD, REFIID, LPVOID *, LPUNKNOWN);
typedef HRESULT(WINAPI *CreateAF)(HINSTANCE, DWORD, LPDIRECTINPUTA *, LPUNKNOWN);

static HINSTANCE inst;
#define P(what, e) printf("%s: 0x%lx\n", what, (unsigned long)(e))

static BOOL CALLBACK dev_cb(const DIDEVICEINSTANCEA *d, void *arg)
{
    ++*(int *)arg;
    printf("  %s: type 0x%lx, size %lu, instance %s\n",
        IsEqualGUID(&d->guidProduct, &GUID_SysMouse) || (d->dwDevType & 0xFF) == 0x12 || (d->dwDevType & 0xFF) == 2 ? "mouse" : "keyboard",
        d->dwDevType & 0xFF, d->dwSize,
        IsEqualGUID(&d->guidInstance, &GUID_SysMouse) ? "GUID_SysMouse" : IsEqualGUID(&d->guidInstance, &GUID_SysKeyboard) ? "GUID_SysKeyboard" : "other");
    return DIENUM_CONTINUE;
}

static BOOL CALLBACK stop_cb(const DIDEVICEINSTANCEA *d, void *arg)
{
    ++*(int *)arg;
    return DIENUM_STOP;
}

struct objs { int axes, buttons, other, n; DWORD want; };

static BOOL CALLBACK obj_cb(const DIDEVICEOBJECTINSTANCEA *o, void *arg)
{
    struct objs *s = arg;
    s->n++;
    if (o->dwType & DIDFT_AXIS) s->axes++;
    else if (o->dwType & DIDFT_BUTTON) s->buttons++;
    else s->other++;
    if (IsEqualGUID(&o->guidType, &GUID_XAxis)) printf("  X: offset %lu, type 0x%lx\n", o->dwOfs, o->dwType);
    if (IsEqualGUID(&o->guidType, &GUID_YAxis)) printf("  Y: offset %lu, type 0x%lx\n", o->dwOfs, o->dwType);
    if (IsEqualGUID(&o->guidType, &GUID_ZAxis)) printf("  Z: offset %lu, type 0x%lx\n", o->dwOfs, o->dwType);
    if (IsEqualGUID(&o->guidType, &GUID_Key) && (DIDFT_GETINSTANCE(o->dwType) == DIK_A || DIDFT_GETINSTANCE(o->dwType) == DIK_RIGHT))
        printf("  key 0x%x: offset %lu, type 0x%lx\n", DIDFT_GETINSTANCE(o->dwType), o->dwOfs, o->dwType);
    return DIENUM_CONTINUE;
}

static HRESULT set_dw(IDirectInputDevice8A *d, REFGUID prop, DWORD obj, DWORD how, DWORD v)
{
    DIPROPDWORD p = {{sizeof p, sizeof p.diph, obj, how}, v};
    return IDirectInputDevice8_SetProperty(d, prop, &p.diph);
}

static HRESULT get_dw(IDirectInputDevice8A *d, REFGUID prop, DWORD obj, DWORD how, DWORD *v)
{
    DIPROPDWORD p = {{sizeof p, sizeof p.diph, obj, how}, 0xCCCCCCCC};
    HRESULT r = IDirectInputDevice8_GetProperty(d, prop, &p.diph);
    *v = p.dwData;
    return r;
}

static void device(IDirectInput8A *di, REFGUID guid, HWND w, HWND child)
{
    IDirectInputDevice8A *d = NULL;
    IDirectInputDevice8W *dw = NULL;
    IUnknown *u = NULL;
    BOOL mouse = IsEqualGUID(guid, &GUID_SysMouse);
    DIDEVCAPS caps = {sizeof caps};
    DIDEVICEINSTANCEA di_a = {sizeof di_a};
    DIDEVICEINSTANCEW di_w = {sizeof di_w};
    struct objs o = {0};
    DIPROPRANGE range = {{sizeof range, sizeof range.diph, DIMOFS_X, DIPH_BYOFFSET}};
    DIDEVICEOBJECTDATA data[4];
    DIMOUSESTATE ms;
    char keys[256];
    DWORD v, n;
    HRESULT r;

    printf("--- %s\n", mouse ? "mouse" : "keyboard");
    P("CreateDevice", IDirectInput8_CreateDevice(di, guid, &d, NULL));
    if (!d) return;
    P("QueryInterface W", r = IDirectInputDevice8_QueryInterface(d, &IID_IDirectInputDevice8W, (void **)&dw));
    if (SUCCEEDED(r)) {
        P("W GetDeviceInfo", IDirectInputDevice8_GetDeviceInfo(dw, &di_w));
        P("  type", di_w.dwDevType & 0xFF);
        IDirectInputDevice8_Release(dw);
    }
    P("QueryInterface a device", IDirectInputDevice8_QueryInterface(d, &IID_IDirectInputA, (void **)&u));
    P("GetCapabilities", IDirectInputDevice8_GetCapabilities(d, &caps));
    printf("  attached %d, type 0x%lx, POVs %lu\n", !!(caps.dwFlags & DIDC_ATTACHED), caps.dwDevType & 0xFF, caps.dwPOVs);
    if (mouse) printf("  axes %lu, buttons %s\n", caps.dwAxes, caps.dwButtons >= 3 ? "3 or more" : "too few");
    caps.dwSize = 5;
    P("GetCapabilities, bad size", IDirectInputDevice8_GetCapabilities(d, &caps));
    P("GetDeviceInfo", IDirectInputDevice8_GetDeviceInfo(d, &di_a));
    P("EnumObjects", IDirectInputDevice8_EnumObjects(d, obj_cb, &o, DIDFT_ALL));
    printf("  axes %d, other %d\n", o.axes, o.other);
    memset(&o, 0, sizeof o);
    IDirectInputDevice8_EnumObjects(d, obj_cb, &o, DIDFT_POV);
    printf("  POVs %d\n", o.n);

    P("Acquire, no format", IDirectInputDevice8_Acquire(d));
    P("GetDeviceState, not acquired", mouse ? IDirectInputDevice8_GetDeviceState(d, sizeof ms, &ms) : IDirectInputDevice8_GetDeviceState(d, 256, keys));
    P("Unacquire, not acquired", IDirectInputDevice8_Unacquire(d));
    P("SetDataFormat NULL", IDirectInputDevice8_SetDataFormat(d, NULL));
    P("SetDataFormat, the other device's", IDirectInputDevice8_SetDataFormat(d, mouse ? &c_dfDIKeyboard : &c_dfDIMouse));
    P("SetDataFormat", IDirectInputDevice8_SetDataFormat(d, mouse ? &c_dfDIMouse : &c_dfDIKeyboard));

    P("level 0", IDirectInputDevice8_SetCooperativeLevel(d, w, 0));
    P("level exclusive and not", IDirectInputDevice8_SetCooperativeLevel(d, w, DISCL_EXCLUSIVE | DISCL_NONEXCLUSIVE | DISCL_FOREGROUND));
    P("level without fore/background", IDirectInputDevice8_SetCooperativeLevel(d, w, DISCL_NONEXCLUSIVE));
    P("level foreground, no window", IDirectInputDevice8_SetCooperativeLevel(d, NULL, DISCL_NONEXCLUSIVE | DISCL_FOREGROUND));
    P("level background, no window", IDirectInputDevice8_SetCooperativeLevel(d, NULL, DISCL_NONEXCLUSIVE | DISCL_BACKGROUND));
    P("level, a child window", IDirectInputDevice8_SetCooperativeLevel(d, child, DISCL_NONEXCLUSIVE | DISCL_FOREGROUND));
    P("level, no such window", IDirectInputDevice8_SetCooperativeLevel(d, (HWND)0x12345678, DISCL_NONEXCLUSIVE | DISCL_FOREGROUND));
    P("level exclusive background", IDirectInputDevice8_SetCooperativeLevel(d, w, DISCL_EXCLUSIVE | DISCL_BACKGROUND));
    P("level exclusive foreground", IDirectInputDevice8_SetCooperativeLevel(d, w, DISCL_EXCLUSIVE | DISCL_FOREGROUND));
    P("level nonexclusive background", IDirectInputDevice8_SetCooperativeLevel(d, w, DISCL_NONEXCLUSIVE | DISCL_BACKGROUND));

    P("get buffer size", get_dw(d, DIPROP_BUFFERSIZE, 0, DIPH_DEVICE, &v)); P("  is", v);
    n = 4;
    P("GetDeviceData, no buffer", IDirectInputDevice8_GetDeviceData(d, sizeof data[0], data, &n, 0));
    P("set buffer size", set_dw(d, DIPROP_BUFFERSIZE, 0, DIPH_DEVICE, 16));
    P("set buffer size, an object", set_dw(d, DIPROP_BUFFERSIZE, 0, DIPH_BYOFFSET, 16));
    P("get buffer size", get_dw(d, DIPROP_BUFFERSIZE, 0, DIPH_DEVICE, &v)); P("  is", v);
    n = 4;
    P("GetDeviceData, not acquired", IDirectInputDevice8_GetDeviceData(d, sizeof data[0], data, &n, 0));
    P("get axis mode", get_dw(d, DIPROP_AXISMODE, 0, DIPH_DEVICE, &v)); P("  is", v);
    if (mouse) {
        P("get X granularity", get_dw(d, DIPROP_GRANULARITY, DIMOFS_X, DIPH_BYOFFSET, &v)); P("  is", v);
        P("get Z granularity", get_dw(d, DIPROP_GRANULARITY, DIMOFS_Z, DIPH_BYOFFSET, &v)); P("  is", v);
        P("get X range", IDirectInputDevice8_GetProperty(d, DIPROP_RANGE, &range.diph));
        printf("  %ld to %ld\n", range.lMin, range.lMax);
    } else {
        P("get a key's scan code", get_dw(d, DIPROP_SCANCODE, DIK_A, DIPH_BYOFFSET, &v));
    }
    P("get no such object", get_dw(d, DIPROP_GRANULARITY, 7777, DIPH_BYOFFSET, &v));
    P("bad header size", (range.diph.dwHeaderSize = 3, IDirectInputDevice8_GetProperty(d, DIPROP_RANGE, &range.diph)));

    P("Acquire", IDirectInputDevice8_Acquire(d));
    P("Acquire again", IDirectInputDevice8_Acquire(d));
    P("GetDeviceState", mouse ? IDirectInputDevice8_GetDeviceState(d, sizeof ms, &ms) : IDirectInputDevice8_GetDeviceState(d, 256, keys));
    P("GetDeviceState, bad size", IDirectInputDevice8_GetDeviceState(d, 5, keys));
    n = 4;
    P("GetDeviceData, nothing", IDirectInputDevice8_GetDeviceData(d, sizeof data[0], data, &n, 0)); printf("  %lu\n", n);
    n = 4;
    P("GetDeviceData, bad size", IDirectInputDevice8_GetDeviceData(d, 7, data, &n, 0));
    P("SetDataFormat, acquired", IDirectInputDevice8_SetDataFormat(d, mouse ? &c_dfDIMouse : &c_dfDIKeyboard));
    P("set buffer size, acquired", set_dw(d, DIPROP_BUFFERSIZE, 0, DIPH_DEVICE, 32));
    P("SetCooperativeLevel, acquired", IDirectInputDevice8_SetCooperativeLevel(d, w, DISCL_NONEXCLUSIVE | DISCL_BACKGROUND));
    P("SetEventNotification, acquired", IDirectInputDevice8_SetEventNotification(d, NULL));
    P("Poll", IDirectInputDevice8_Poll(d));
    P("Unacquire", IDirectInputDevice8_Unacquire(d));
    P("GetForceFeedbackState", IDirectInputDevice8_GetForceFeedbackState(d, &v));
    P("Release", IDirectInputDevice8_Release(d));
}

int main(void)
{
    IDirectInput8A *di = NULL;
    IDirectInput8W *diw = NULL;
    IDirectInputA *old = NULL;
    IDirectInput7A *d7 = NULL;
    IDirectInputDeviceA *dev = NULL;
    IDirectInputDevice7A *dev7 = NULL;
    IUnknown *u = NULL;
    HMODULE m;
    HWND w, child;
    GUID junk = {0x12345678, 1, 2, {3}};
    int n;

    setvbuf(stdout, NULL, _IONBF, 0);
    inst = GetModuleHandleA(NULL);
    P("version 0x0700", DirectInput8Create(inst, 0x700, &IID_IDirectInput8A, (void **)&di, NULL));
    P("version 0x0900", DirectInput8Create(inst, 0x900, &IID_IDirectInput8A, (void **)&di, NULL));
    P("version 0", DirectInput8Create(inst, 0, &IID_IDirectInput8A, (void **)&di, NULL));
    P("no instance", DirectInput8Create(NULL, 0x800, &IID_IDirectInput8A, (void **)&di, NULL));
    P("no out", DirectInput8Create(inst, 0x800, &IID_IDirectInput8A, NULL, NULL));
    P("IID_IDirectInputA", DirectInput8Create(inst, 0x800, &IID_IDirectInputA, (void **)&di, NULL));
    P("create", DirectInput8Create(inst, 0x800, &IID_IDirectInput8A, (void **)&di, NULL));
    if (!di) return 1;
    P("QueryInterface W", IDirectInput8_QueryInterface(di, &IID_IDirectInput8W, (void **)&diw));
    if (diw) IDirectInput8_Release(diw);

    n = 0;
    printf("EnumDevices, all:\n"); P("", IDirectInput8_EnumDevices(di, DI8DEVCLASS_ALL, dev_cb, &n, DIEDFL_ATTACHEDONLY));
    printf("EnumDevices, keyboards:\n"); P("", IDirectInput8_EnumDevices(di, DI8DEVCLASS_KEYBOARD, dev_cb, &n, 0));
    printf("EnumDevices, pointers:\n"); P("", IDirectInput8_EnumDevices(di, DI8DEVCLASS_POINTER, dev_cb, &n, 0));
    printf("EnumDevices, mice by type:\n"); P("", IDirectInput8_EnumDevices(di, DI8DEVTYPE_MOUSE, dev_cb, &n, 0));
    printf("EnumDevices, game controllers:\n"); P("", IDirectInput8_EnumDevices(di, DI8DEVCLASS_GAMECTRL, dev_cb, &n, DIEDFL_ATTACHEDONLY));
    printf("EnumDevices, force feedback:\n"); P("", IDirectInput8_EnumDevices(di, DI8DEVCLASS_ALL, dev_cb, &n, DIEDFL_FORCEFEEDBACK));
    n = 0;
    P("EnumDevices, stopped", IDirectInput8_EnumDevices(di, DI8DEVCLASS_ALL, stop_cb, &n, 0)); printf("  called %d\n", n);
    P("EnumDevices, bad class", IDirectInput8_EnumDevices(di, 9, dev_cb, &n, 0));
    P("EnumDevices, bad flags", IDirectInput8_EnumDevices(di, 0, dev_cb, &n, 0x80));
    P("EnumDevices, no callback", IDirectInput8_EnumDevices(di, 0, NULL, &n, 0));
    P("GetDeviceStatus mouse", IDirectInput8_GetDeviceStatus(di, &GUID_SysMouse));
    P("GetDeviceStatus junk", IDirectInput8_GetDeviceStatus(di, &junk));
    P("CreateDevice junk", IDirectInput8_CreateDevice(di, &junk, (IDirectInputDevice8A **)&dev, NULL));
    P("CreateDevice no guid", IDirectInput8_CreateDevice(di, NULL, (IDirectInputDevice8A **)&dev, NULL));

    w = CreateWindowA("STATIC", "din1", WS_OVERLAPPEDWINDOW | WS_VISIBLE, 100, 100, 200, 100, NULL, NULL, inst, NULL);
    child = CreateWindowA("STATIC", "child", WS_CHILD | WS_VISIBLE, 0, 0, 20, 20, w, NULL, inst, NULL);
    device(di, &GUID_SysMouse, w, child);
    device(di, &GUID_SysKeyboard, w, child);
    P("Release", IDirectInput8_Release(di));

    printf("--- CoCreateInstance\n");
    CoInitialize(NULL);
    di = NULL;
    P("CLSID_DirectInput8", CoCreateInstance(&CLSID_DirectInput8, NULL, CLSCTX_INPROC_SERVER, &IID_IDirectInput8A, (void **)&di));
    if (di) {
        n = 0;
        P("EnumDevices before Initialize", IDirectInput8_EnumDevices(di, 0, stop_cb, &n, 0));
        P("CreateDevice before Initialize", IDirectInput8_CreateDevice(di, &GUID_SysMouse, (IDirectInputDevice8A **)&dev, NULL));
        P("Initialize", IDirectInput8_Initialize(di, inst, 0x800));
        P("EnumDevices", IDirectInput8_EnumDevices(di, 0, stop_cb, &n, 0));
        IDirectInput8_Release(di);
    }
    P("a class that isn't there", CoCreateInstance(&junk, NULL, CLSCTX_INPROC_SERVER, &IID_IUnknown, (void **)&u));

    printf("--- dinput.dll\n");
    m = LoadLibraryA("dinput.dll");
    if (m) {
        CreateAF create_a = (CreateAF)GetProcAddress(m, "DirectInputCreateA");
        CreateExF create_ex = (CreateExF)GetProcAddress(m, "DirectInputCreateEx");
        P("DirectInputCreateA 0x0800", create_a(inst, 0x800, &old, NULL));
        P("DirectInputCreateA 0x0500", create_a(inst, 0x500, &old, NULL));
        if (old) {
            printf("EnumDevices, all:\n"); P("", IDirectInput_EnumDevices(old, 0, dev_cb, &n, 0));
            printf("EnumDevices, mice:\n"); P("", IDirectInput_EnumDevices(old, DIDEVTYPE_MOUSE, dev_cb, &n, 0));
            P("CreateDevice", IDirectInput_CreateDevice(old, &GUID_SysKeyboard, &dev, NULL));
            P("  as IDirectInputDevice7A", IDirectInputDevice_QueryInterface(dev, &IID_IDirectInputDevice7A, (void **)&dev7));
            if (dev7) IDirectInputDevice_Release(dev7);
            P("  as IDirectInputDevice8A", IDirectInputDevice_QueryInterface(dev, &IID_IDirectInputDevice8A, (void **)&u));
            IDirectInputDevice_Release(dev);
            IDirectInput_Release(old);
        }
        P("DirectInputCreateEx 0x0700", create_ex(inst, 0x700, &IID_IDirectInput7A, (void **)&d7, NULL));
        if (d7) {
            P("CreateDeviceEx", IDirectInput7_CreateDeviceEx(d7, &GUID_SysMouse, &IID_IDirectInputDevice7A, (void **)&dev7, NULL));
            if (dev7) IDirectInputDevice_Release(dev7);
            IDirectInput7_Release(d7);
        }
    }
    printf("done\n");
    return 0;
}
