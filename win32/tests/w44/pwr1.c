// The battery and charger as a Windows program sees them.
#include <windows.h>
#include <stdio.h>
int main(void) {
    SYSTEM_POWER_STATUS s;
    if (!GetSystemPowerStatus(&s)) { printf("pwr1: FAIL (error %lu)\n", GetLastError()); return 1; }
    printf("pwr1: charger %u, flag %u, %u%%, %ld s left, full %ld s\n", s.ACLineStatus, s.BatteryFlag, s.BatteryLifePercent, (long)s.BatteryLifeTime, (long)s.BatteryFullLifeTime);
    return 0;
}
