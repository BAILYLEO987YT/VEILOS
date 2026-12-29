// Made-up firmware for the thermal tests: a zone whose temperature and two
// fans the test controls and sees, and the sleep methods.
//
//   0x2FF  COM2's scratch register: the temperature, degrees C
//   0x4E2  a second debug console: a letter for each thing the firmware is told
//
// zone.aml is this, compiled (iasl zone.asl). tools/hosttests runs it on
// ports in memory, run.py in QEMU.
DefinitionBlock ("zone.aml", "SSDT", 2, "VEILOS", "THERMTST", 1)
{
    OperationRegion (\TREG, SystemIO, 0x2FF, 1)
    Field (\TREG, ByteAcc, NoLock, Preserve) { TEMP, 8 }
    OperationRegion (\SREG, SystemIO, 0x4E2, 1)
    Field (\SREG, ByteAcc, NoLock, Preserve) { SAID, 8 }

    Name (\INIT, 0)
    Name (\PWR0, 0)
    Name (\PWR1, 1)

    // "p" or "P" then the state; lower case: before \_SB._INI ran.
    Method (\_PTS, 1, NotSerialized)
    {
        If (INIT) { SAID = 0x50 } Else { SAID = 0x70 }
        SAID = 0x30 + Arg0
        Sleep (5)
    }
    Method (\_WAK, 1, NotSerialized)
    {
        SAID = 0x57
        SAID = 0x30 + Arg0
        Return (Package () { 0, 0 })
    }

    Scope (\_SB)
    {
        Device (TDEV)
        {
            Name (_HID, "VEIL0001")
            Method (_INI, 0, NotSerialized) { INIT = 1 }
        }
        // Off until the OS turns it on: F, f.
        PowerResource (PFN0, 0, 0)
        {
            Method (_STA, 0, NotSerialized) { Return (PWR0) }
            Method (_ON, 0, NotSerialized) { PWR0 = 1  SAID = 0x46 }
            Method (_OFF, 0, NotSerialized) { PWR0 = 0  SAID = 0x66 }
        }
        Device (FAN0)
        {
            Name (_HID, EisaId ("PNP0C0B"))
            Name (_UID, 0)
            Name (_PR0, Package () { PFN0 })
        }
        // On already, by the firmware itself: G would be on, g off.
        PowerResource (PFN1, 0, 0)
        {
            Method (_STA, 0, NotSerialized) { Return (PWR1) }
            Method (_ON, 0, NotSerialized) { PWR1 = 1  SAID = 0x47 }
            Method (_OFF, 0, NotSerialized) { PWR1 = 0  SAID = 0x67 }
        }
        Device (FAN1)
        {
            Name (_HID, EisaId ("PNP0C0B"))
            Name (_UID, 1)
            Name (_PR0, Package () { PFN1 })
        }
    }

    Scope (\_TZ)
    {
        ThermalZone (THRM)
        {
            Method (_TMP, 0, Serialized) { Return (2732 + (TEMP * 10)) }
            Method (_CRT, 0, Serialized) { Return (2732 + 1000) }
            Method (_HOT, 0, Serialized) { Return (2732 + 900) }
            Method (_AC0, 0, Serialized) { Return (2732 + 700) }
            Method (_AC1, 0, Serialized) { Return (2732 + 550) }
            Name (_AL0, Package () { \_SB.FAN0, \_SB.FAN1 })
            Name (_AL1, Package () { \_SB.FAN1 })
            Name (_TZP, 50)
        }
    }
}
