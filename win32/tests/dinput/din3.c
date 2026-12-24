/* din3.exe: what a program can't read of the kernel's raw input, whatever it
 * asks for: events from before its first question, from another session, or
 * from the lock screen. It asks the kernel itself (nt_abi::raw_input), as
 * dinput8.dll never asks for old events. sessions.py runs it, does the typing
 * and says what should come out; alone it prints what it finds. */
#include <windows.h>
#include <stdio.h>
#include <stdlib.h>

typedef struct { UINT time, seq; BYTE kind, code, down, buttons; int dx, dy, wheel; } Event;
typedef struct { UINT next, count, lost, focused, now, buttons, keys[8]; Event e[64]; } Batch;
static LONG (WINAPI *ask)(ULONGLONG what, void *out);
#define READ 0x20
#define FROM_NOW 0x100

/* Every event from number `since`: the keys pressed, and how much else. */
static void show(const char *what, UINT since)
{
    static Batch b;
    UINT keys = 0, mouse = 0, i, lost = 0, rounds = 0, all = 0, from = since;
    printf("%s: pressed", what);
    do {
        ask(READ | (ULONGLONG)since << 32, &b);
        since = b.next;
        lost += b.lost;
        all += b.count;
        for (i = 0; i < b.count; i++) {
            if (b.e[i].kind) mouse++;
            else if (b.e[i].down) { keys++; printf(" %02x", b.e[i].code); }
        }
    } while (b.count == 64 && ++rounds < 40);
    printf("; keys %u, mouse %u, lost %u, read %u of %u\n", keys, mouse, lost, all, since - from);
}

static UINT now(void)
{
    static Batch b;
    ask(READ | FROM_NOW, &b);
    return b.next;
}

static void until(BYTE code)
{
    static Batch b;
    do { Sleep(30); ask(READ | FROM_NOW, &b); } while (!(b.keys[code / 32] >> code % 32 & 1));
}

int main(void)
{
    UINT start;
    setvbuf(stdout, NULL, _IONBF, 0);
    ask = (void *)GetProcAddress(GetModuleHandleA("ntdll.dll"), "VeilUserQuery");
    if (!ask) { printf("no VeilUserQuery\n"); return 1; }
    show("first, from 1", 1);
    show("from 0", 0);
    start = now();
    show("1000 back", start - 1000);
    show("ahead", start + 5000);
    printf("READY\n");
    until(0x43); /* F9 */
    show("since the start", start);
    show("1000 back, later", now() - 1000);
    printf("done\n");
    return 0;
}
