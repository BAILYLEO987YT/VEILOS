// A made-up laptop's touchpad, for the host tests (tools/hosttests/tests/
// touchpad.rs): HID over I2C, as firmware has it. To make pad.aml again:
//   iasl -p pad pad.asl
DefinitionBlock ("", "DSDT", 2, "VEILOS", "PAD", 1)
{
    Name (\TPDM, Zero)
    Scope (\_SB)
    {
        Device (PCI0)
        {
            Name (_HID, EisaId ("PNP0A08"))
            Device (I2C0)
            {
                Name (_ADR, 0x00150000)
                Method (FMCN, 0) { Return (Package () { 0x80, 0x100, 0x20 }) }
                Device (TPD0)
                {
                    Name (_HID, "VEIL0001")
                    Name (_CID, "PNP0C50")
                    Name (SBFB, ResourceTemplate ()
                    {
                        I2cSerialBusV2 (0x0000, ControllerInitiated, 400000, AddressingMode7Bit, "\\_SB.PCI0.I2C0",,, SPAD)
                    })
                    Name (SBFG, ResourceTemplate ()
                    {
                        GpioInt (Level, ActiveLow, ExclusiveAndWake, PullDefault, 0, "\\_SB.PCI0.GPI0") { 0 }
                    })
                    CreateWordField (SBFB, SPAD._ADR, BADR)
                    Method (_INI) { BADR = 0x2C }
                    Method (_DSM, 4, Serialized)
                    {
                        If (Arg0 == ToUUID ("3cdff6f7-4267-4555-ad05-b30a3d8938de"))
                        {
                            If (Arg2 == Zero) { Return (Buffer () { 0x03 }) }
                            If (Arg1 == One && Arg2 == One) { Return (0x20) }
                        }
                        Return (Buffer () { 0x00 })
                    }
                    Method (_STA) { Return (0x0F) }
                    Method (_CRS) { Return (ConcatenateResTemplate (SBFG, SBFB)) }
                }
                // Not there.
                Device (TPL1)
                {
                    Name (_HID, "VEIL0002")
                    Name (_CID, "PNP0C50")
                    Name (_STA, Zero)
                }
            }
            Device (I2C1)
            {
                Name (_ADR, 0x00150001)
                // There, but it doesn't say where.
                Device (TPD1)
                {
                    Name (_HID, "PNP0C50")
                    Name (_CRS, ResourceTemplate () { Memory32Fixed (ReadWrite, 0xFED00000, 0x400) })
                }
            }
        }
    }
}
