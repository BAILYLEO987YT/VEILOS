// A made-up laptop for the sleep tests: a battery, a charger and a lid that
// the test sets, and an event the lid wakes the PC by.
//
//   0x2FF  COM2's scratch register: bit 0 the lid is open, bit 1 the charger
//          is plugged in, bit 7 the test has set it (the chip forgets it in
//          a sleep: as it was, until then)
//   0x4E2  a second debug console: a letter for each thing the firmware is
//          told: L and 0 or 1 (the lid may wake the PC), P3, W3 (_PTS, _WAK)
//
// laptop.aml is this, compiled (iasl laptop.asl).
DefinitionBlock ("laptop.aml", "SSDT", 2, "VEILOS", "LAPTOP", 1)
{
    OperationRegion (\TREG, SystemIO, 0x2FF, 1)
    Field (\TREG, ByteAcc, NoLock, Preserve) { TSET, 8 }
    Name (\LAST, 3)
    Method (\NOWS, 0, Serialized)
    {
        Local0 = TSET
        If (Local0 & 0x80) { LAST = Local0 }
        Return (LAST)
    }
    OperationRegion (\SREG, SystemIO, 0x4E2, 1)
    Field (\SREG, ByteAcc, NoLock, Preserve) { SAID, 8 }

    Method (\_PTS, 1, NotSerialized) { SAID = 0x50  SAID = 0x30 + Arg0 }
    Method (\_WAK, 1, NotSerialized) { SAID = 0x57  SAID = 0x30 + Arg0  Return (Package () { 0, 0 }) }

    Scope (\_SB)
    {
        Device (LID0)
        {
            Name (_HID, EisaId ("PNP0C0D"))
            Method (_LID, 0, NotSerialized) { Return (NOWS () & 1) }
            Name (_PRW, Package () { 0x0B, 3 })
            Method (_PSW, 1, NotSerialized) { SAID = 0x4C  SAID = 0x30 + Arg0 }
        }
        Device (AC0)
        {
            Name (_HID, "ACPI0003")
            Method (_PSR, 0, NotSerialized) { Return ((NOWS () >> 1) & 1) }
        }
        Device (BAT0)
        {
            Name (_HID, EisaId ("PNP0C0A"))
            Method (_STA, 0, NotSerialized) { Return (0x1F) }
            // mAh; what it holds new, now; 12 V; its names.
            Name (_BIF, Package () { 1, 4000, 3600, 1, 12000, 360, 180, 10, 10, "TEST", "1", "LION", "VEILOS" })
            Method (_BST, 0, NotSerialized)
            {
                If (NOWS () & 2) { Return (Package () { 0, 0, 2500, 12000 }) }
                Return (Package () { 1, 800, 2500, 12000 })
            }
        }
    }
}
