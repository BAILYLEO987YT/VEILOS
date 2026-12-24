int DriverEntry(void*d,void*r){ *(volatile int*)0x10 = 1; return 0; }
