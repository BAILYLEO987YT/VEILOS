//! The functions of Windows' DLLs that 32-bit programs can call, and what each
//! one's arguments are: api.rs says how to read them.

pub const DLLS: &[&str] = &["advapi32.dll", "bcrypt.dll", "bcryptprimitives.dll", "comctl32.dll", "comdlg32.dll", "crypt32.dll", "dwmapi.dll", "gdi32.dll", "imm32.dll", "kernel32.dll", "mpr.dll", "msftedit.dll", "msi.dll", "msimg32.dll", "msvcrt.dll", "netapi32.dll", "ntdll.dll", "ole32.dll", "oleacc.dll", "oleaut32.dll", "powrprof.dll", "psapi.dll", "riched20.dll", "riched32.dll", "rpcrt4.dll", "secur32.dll", "setupapi.dll", "shcore.dll", "shell32.dll", "shlwapi.dll", "ucrtbase.dll", "urlmon.dll", "user32.dll", "uxtheme.dll", "version.dll", "winhttp.dll", "wininet.dll", "winmm.dll", "winspool.drv", "ws2_32.dll", "wsock32.dll", "wtsapi32.dll"];

/// Functions imported by number.
pub const ORDINALS: &[(&str, u16, &str)] = &[("comctl32", 17, "InitCommonControls"), ("comctl32", 410, "SetWindowSubclass"), ("comctl32", 412, "RemoveWindowSubclass"), ("comctl32", 413, "DefSubclassProc"), ("shell32", 680, "IsUserAnAdmin"), ("oleaut32", 2, "SysAllocString"), ("oleaut32", 4, "SysAllocStringLen"), ("oleaut32", 5, "SysReAllocStringLen"), ("oleaut32", 6, "SysFreeString"), ("oleaut32", 7, "SysStringLen"), ("oleaut32", 8, "VariantInit"), ("oleaut32", 9, "VariantClear"), ("oleaut32", 10, "VariantCopy"), ("oleaut32", 11, "VariantCopyInd"), ("oleaut32", 12, "VariantChangeType"), ("oleaut32", 147, "VariantChangeTypeEx"), ("oleaut32", 149, "SysStringByteLen"), ("oleaut32", 150, "SysAllocStringByteLen"), ("oleaut32", 200, "GetErrorInfo")];

pub const TABLE: &str = "\
advapi32 AdjustTokenPrivileges 6
advapi32 AllocateAndInitializeSid 10 >h
advapi32 CheckTokenMembership 3
advapi32 ConvertSidToStringSidW 1 >h
advapi32 ConvertStringSecurityDescriptorToSecurityDescriptorW 2 >h 1
advapi32 CopySid 3
advapi32 EqualSid 2
advapi32 FreeSid 1
advapi32 GetLengthSid 1
advapi32 GetTokenInformation !5
advapi32 GetUserNameA 2
advapi32 GetUserNameW 2
advapi32 InitializeSecurityDescriptor !2
advapi32 IsTextUnicode 3
advapi32 IsValidSid 1
advapi32 LookupPrivilegeValueA 3
advapi32 LookupPrivilegeValueW 3
advapi32 OpenProcessToken 2 >h
advapi32 OpenThreadToken 3 >h
advapi32 RegCloseKey 1
advapi32 RegConnectRegistryW 2 >h
advapi32 RegCreateKeyA 2 >h
advapi32 RegCreateKeyExA 6 <SA >h 1
advapi32 RegCreateKeyExW 6 <SA >h 1
advapi32 RegCreateKeyW 2 >h
advapi32 RegDeleteKeyA 2
advapi32 RegDeleteKeyExA 4
advapi32 RegDeleteKeyExW 4
advapi32 RegDeleteKeyW 2
advapi32 RegDeleteTreeW 2
advapi32 RegDeleteValueA 2
advapi32 RegDeleteValueW 2
advapi32 RegEnumKeyExA 8
advapi32 RegEnumKeyExW 8
advapi32 RegEnumKeyW 4
advapi32 RegEnumValueA 8
advapi32 RegEnumValueW 8
advapi32 RegFlushKey 1
advapi32 RegGetValueW 7
advapi32 RegLoadKeyW 3
advapi32 RegOpenKeyA 2 >h
advapi32 RegOpenKeyExA 4 >h
advapi32 RegOpenKeyExW 4 >h
advapi32 RegOpenKeyW 2 >h
advapi32 RegQueryInfoKeyW 12
advapi32 RegQueryValueExA 6
advapi32 RegQueryValueExW 6
advapi32 RegReplaceKeyW 4
advapi32 RegRestoreKeyW 3
advapi32 RegSaveKeyW 3
advapi32 RegSetValueExA 6
advapi32 RegSetValueExW 6
advapi32 RegUnLoadKeyW 2
advapi32 SetSecurityDescriptorDacl !4
advapi32 SystemFunction036 2
bcrypt BCryptCloseAlgorithmProvider 2
bcrypt BCryptGenRandom 4
bcrypt BCryptOpenAlgorithmProvider >h 3
bcryptprimitives ProcessPrng 2
comctl32 DefSubclassProc 1 M
comctl32 FlatSB_GetScrollInfo 3
comctl32 FlatSB_GetScrollPos 2
comctl32 FlatSB_SetScrollInfo 4
comctl32 FlatSB_SetScrollPos 4
comctl32 FlatSB_SetScrollProp 4
comctl32 ImageList_Add 3
comctl32 ImageList_AddMasked 3
comctl32 ImageList_BeginDrag 4
comctl32 ImageList_Copy 5
comctl32 ImageList_Create 5
comctl32 ImageList_Destroy 1
comctl32 ImageList_DragEnter 3
comctl32 ImageList_DragLeave 1
comctl32 ImageList_DragMove 2
comctl32 ImageList_DragShowNolock 1
comctl32 ImageList_Draw 6
comctl32 ImageList_DrawEx 10
comctl32 ImageList_DrawIndirect <IMAGELISTDRAW
comctl32 ImageList_EndDrag
comctl32 ImageList_GetBkColor 1
comctl32 ImageList_GetDragImage 2
comctl32 ImageList_GetIcon 3
comctl32 ImageList_GetIconSize 3
comctl32 ImageList_GetImageCount 1
comctl32 ImageList_GetImageInfo 2 >IMAGEINFO
comctl32 ImageList_LoadImageW 7
comctl32 ImageList_Read =1:0
comctl32 ImageList_Remove 2
comctl32 ImageList_Replace 4
comctl32 ImageList_ReplaceIcon 3
comctl32 ImageList_SetBkColor 2
comctl32 ImageList_SetIconSize 3
comctl32 ImageList_SetImageCount 2
comctl32 ImageList_SetOverlayImage 3
comctl32 ImageList_Write =2:0
comctl32 InitCommonControls
comctl32 InitCommonControlsEx 1
comctl32 InitializeFlatSB 1
comctl32 RemoveWindowSubclass 1 P6 1
comctl32 SetWindowSubclass 1 P6 2
comctl32 _TrackMouseEvent =TME
comdlg32 CommDlgExtendedError
comdlg32 GetOpenFileNameA =OFN
comdlg32 GetOpenFileNameW =OFN
comdlg32 GetSaveFileNameA =OFN
comdlg32 GetSaveFileNameW =OFN
dwmapi DwmDefWindowProc =5:0
dwmapi DwmExtendFrameIntoClientArea 2
dwmapi DwmGetColorizationColor 2
dwmapi DwmGetWindowAttribute 4
dwmapi DwmIsCompositionEnabled 1
dwmapi DwmSetWindowAttribute 4
gdi32 AbortDoc 1
gdi32 AddFontResourceW 1
gdi32 AngleArc 6
gdi32 Arc 9
gdi32 ArcTo 9
gdi32 BitBlt 9
gdi32 Chord 9
gdi32 CombineRgn 4
gdi32 CopyEnhMetaFileW 2
gdi32 CreateBitmap 5
gdi32 CreateBitmapIndirect <BITMAP
gdi32 CreateBrushIndirect <LOGBRUSH
gdi32 CreateCompatibleBitmap 3
gdi32 CreateCompatibleDC 1
gdi32 CreateDCW 4
gdi32 CreateDIBSection 3 >h 2
gdi32 CreateDIBitmap 6
gdi32 CreateFontA 14
gdi32 CreateFontIndirectA 1
gdi32 CreateFontIndirectW 1
gdi32 CreateFontW 14
gdi32 CreateHalftonePalette 1
gdi32 CreateHatchBrush 2
gdi32 CreateICW 4
gdi32 CreatePalette 1
gdi32 CreatePatternBrush 1
gdi32 CreatePen 3
gdi32 CreatePenIndirect 1
gdi32 CreateRectRgn 4
gdi32 CreateRectRgnIndirect 1
gdi32 CreateSolidBrush 1
gdi32 DPtoLP 3
gdi32 DeleteDC 1
gdi32 DeleteEnhMetaFile 1
gdi32 DeleteObject 1
gdi32 Ellipse 5
gdi32 EndDoc 1
gdi32 EndPage 1
gdi32 EnumFontFamiliesExA 2 P4 2
gdi32 EnumFontFamiliesExW 2 P4 2
gdi32 EnumFontsW 2 P4 1
gdi32 ExcludeClipRect 5
gdi32 ExtFloodFill 5
gdi32 ExtTextOutA 8
gdi32 ExtTextOutW 8
gdi32 FillRgn 3
gdi32 FrameRgn 5
gdi32 GdiFlush
gdi32 GetBitmapBits 3
gdi32 GetBkColor 1
gdi32 GetBkMode 1
gdi32 GetBrushOrgEx 2
gdi32 GetClipBox 2
gdi32 GetClipRgn 2
gdi32 GetCurrentObject 2
gdi32 GetCurrentPositionEx 2
gdi32 GetDIBColorTable 4
gdi32 GetDIBits 7
gdi32 GetDeviceCaps 2
gdi32 GetEnhMetaFileBits 3
gdi32 GetEnhMetaFileDescriptionW 3
gdi32 GetEnhMetaFileHeader 3
gdi32 GetEnhMetaFilePaletteEntries 3
gdi32 GetLayout 1
gdi32 GetMapMode 1
gdi32 GetNearestPaletteIndex 2
gdi32 GetObjectA !3
gdi32 GetObjectW !3
gdi32 GetPaletteEntries 4
gdi32 GetPixel 3
gdi32 GetRgnBox 2
gdi32 GetStockObject 1
gdi32 GetStretchBltMode 1
gdi32 GetSystemPaletteEntries 4
gdi32 GetTextAlign 1
gdi32 GetTextColor 1
gdi32 GetTextExtentExPointW 7
gdi32 GetTextExtentPoint32A 4
gdi32 GetTextExtentPoint32W 4
gdi32 GetTextExtentPointW 4
gdi32 GetTextFaceA 3
gdi32 GetTextFaceW 3
gdi32 GetTextMetricsA 2
gdi32 GetTextMetricsW 2
gdi32 GetViewportOrgEx 2
gdi32 GetWinMetaFileBits 5
gdi32 GetWindowOrgEx 2
gdi32 IntersectClipRect 5
gdi32 LineDDA 4 P3 1
gdi32 LineTo 3
gdi32 MaskBlt 12
gdi32 MoveToEx 4
gdi32 PatBlt 6
gdi32 Pie 9
gdi32 PlayEnhMetaFile 3
gdi32 PolyBezier 3
gdi32 PolyBezierTo 3
gdi32 Polygon 3
gdi32 Polyline 3
gdi32 PtInRegion 3
gdi32 RealizePalette 1
gdi32 RectVisible 2
gdi32 Rectangle 5
gdi32 RemoveFontResourceW 1
gdi32 ResizePalette 2
gdi32 RestoreDC 2
gdi32 RoundRect 7
gdi32 SaveDC 1
gdi32 SelectClipRgn 2
gdi32 SelectObject 2
gdi32 SelectPalette 3
gdi32 SetAbortProc 1 P2
gdi32 SetBkColor 2
gdi32 SetBkMode 2
gdi32 SetBrushOrgEx 4
gdi32 SetDIBColorTable 4
gdi32 SetDIBits 7
gdi32 SetEnhMetaFileBits 2
gdi32 SetMapMode 2
gdi32 SetPixel 4
gdi32 SetROP2 2
gdi32 SetRectRgn 5
gdi32 SetStretchBltMode 2
gdi32 SetTextAlign 2
gdi32 SetTextColor 2
gdi32 SetViewportExtEx 4
gdi32 SetViewportOrgEx 4
gdi32 SetWinMetaFileBits 4
gdi32 SetWindowExtEx 4
gdi32 SetWindowOrgEx 4
gdi32 StartDocW 1 <DOCINFO
gdi32 StartPage 1
gdi32 StretchBlt 11
gdi32 StretchDIBits 13
gdi32 TextOutA 5
gdi32 TextOutW 5
gdi32 UnrealizeObject 1
imm32 ImmAssociateContext 2
imm32 ImmAssociateContextEx 3
imm32 ImmGetCompositionStringW 4
imm32 ImmGetContext 1
imm32 ImmGetConversionStatus 3
imm32 ImmIsIME 1
imm32 ImmNotifyIME 4
imm32 ImmReleaseContext 2
imm32 ImmSetConversionStatus 3
imm32 ImmSetOpenStatus 2
kernel32 AddVectoredExceptionHandler =2:1
kernel32 AllocConsole
kernel32 AttachConsole 1
kernel32 CloseHandle 1
kernel32 CompareFileTime 2
kernel32 CompareStringOrdinal 5
kernel32 CompareStringW 6
kernel32 ConnectNamedPipe 1 =OVERLAPPED
kernel32 CopyFileA 3
kernel32 CopyFileW 3
kernel32 CreateDirectoryA 1 <SA
kernel32 CreateDirectoryW 1 <SA
kernel32 CreateEventA <SA 3
kernel32 CreateEventW <SA 3
kernel32 CreateFileA 3 <SA 3
kernel32 CreateFileMappingA 1 <SA 4
kernel32 CreateFileMappingW 1 <SA 4
kernel32 CreateFileW 3 <SA 3
kernel32 CreateMutexA <SA 2
kernel32 CreateMutexW <SA 2
kernel32 CreateNamedPipeW 7 <SA
kernel32 CreatePipe >h >h <SA 1
kernel32 CreateProcessA 2 <SA <SA 4 <SI >PI
kernel32 CreateProcessW 2 <SA <SA 4 <SI >PI
kernel32 CreateSemaphoreA <SA 3
kernel32 CreateSemaphoreW <SA 3
kernel32 CreateThread !6
kernel32 CreateToolhelp32Snapshot 2
kernel32 CreateWaitableTimerExW <SA 3
kernel32 DecodePointer 1
kernel32 DeleteCriticalSection !1
kernel32 DeleteFileA 1
kernel32 DeleteFileW 1
kernel32 DeviceIoControl 7 =OVERLAPPED
kernel32 DisableThreadLibraryCalls !1
kernel32 DisconnectNamedPipe 1
kernel32 DuplicateHandle 3 >h 3
kernel32 EncodePointer 1
kernel32 EnterCriticalSection !1
kernel32 EnumCalendarInfoW P1 3
kernel32 EnumResourceNamesW I 1 P4 1
kernel32 EnumSystemLocalesW P1 1
kernel32 ExitProcess 1
kernel32 ExitThread !1
kernel32 ExpandEnvironmentStringsA 3
kernel32 ExpandEnvironmentStringsW 3
kernel32 FileTimeToLocalFileTime 2
kernel32 FileTimeToSystemTime 2
kernel32 FindClose 1
kernel32 FindFirstFileA 2
kernel32 FindFirstFileExW 6
kernel32 FindFirstFileW 2
kernel32 FindNextFileA 2
kernel32 FindNextFileW 2
kernel32 FindResourceA I 2
kernel32 FindResourceExW I 3
kernel32 FindResourceW I 2
kernel32 FlushFileBuffers 1
kernel32 FlushInstructionCache 3
kernel32 FormatMessageA !7
kernel32 FormatMessageW !7
kernel32 FreeConsole
kernel32 FreeEnvironmentStringsW 1
kernel32 FreeLibrary !1
kernel32 FreeResource 1
kernel32 GetACP
kernel32 GetCPInfo 2
kernel32 GetCPInfoExW 3
kernel32 GetCommandLineA !0
kernel32 GetCommandLineW !0
kernel32 GetComputerNameW 2
kernel32 GetConsoleCP
kernel32 GetConsoleMode 2
kernel32 GetConsoleOutputCP 0
kernel32 GetConsoleWindow
kernel32 GetCurrentDirectoryA 2
kernel32 GetCurrentDirectoryW 2
kernel32 GetCurrentProcess
kernel32 GetCurrentProcessId
kernel32 GetCurrentThread
kernel32 GetCurrentThreadId
kernel32 GetDateFormatW 6
kernel32 GetDiskFreeSpaceA 5
kernel32 GetDiskFreeSpaceExA 4
kernel32 GetDiskFreeSpaceExW 4
kernel32 GetDiskFreeSpaceW 5
kernel32 GetDriveTypeW 1
kernel32 GetEnvironmentStringsW
kernel32 GetEnvironmentVariableA 3
kernel32 GetEnvironmentVariableW 3
kernel32 GetExitCodeProcess 2
kernel32 GetExitCodeThread 2
kernel32 GetFileAttributesA 1
kernel32 GetFileAttributesExA 3
kernel32 GetFileAttributesExW 3
kernel32 GetFileAttributesW 1
kernel32 GetFileInformationByHandle 2
kernel32 GetFileInformationByHandleEx 4
kernel32 GetFileSize 2
kernel32 GetFileSizeEx 2
kernel32 GetFileTime 4
kernel32 GetFileType 1
kernel32 GetFinalPathNameByHandleW 4
kernel32 GetFullPathNameA 3 >h
kernel32 GetFullPathNameW 3 >h
kernel32 GetLastError
kernel32 GetLocalTime 1
kernel32 GetLocaleInfoA 4
kernel32 GetLocaleInfoW 4
kernel32 GetLogicalDrives
kernel32 GetLogicalProcessorInformation =2:0
kernel32 GetLongPathNameW 3
kernel32 GetModuleFileNameA !3
kernel32 GetModuleFileNameW !3
kernel32 GetModuleHandleA !1
kernel32 GetModuleHandleExW !3
kernel32 GetModuleHandleW !1
kernel32 GetNativeSystemInfo >SYSINFO
kernel32 GetOEMCP
kernel32 GetOverlappedResult 1 =OVERLAPPED 2
kernel32 GetPrivateProfileIntA 4
kernel32 GetPrivateProfileIntW 4
kernel32 GetPrivateProfileSectionNamesW 3
kernel32 GetPrivateProfileSectionW 4
kernel32 GetPrivateProfileStringA 6
kernel32 GetPrivateProfileStringW 6
kernel32 GetProcAddress !2
kernel32 GetProcessHeap
kernel32 GetProcessId 1
kernel32 GetProfileStringW 5
kernel32 GetShortPathNameA 3
kernel32 GetShortPathNameW 3
kernel32 GetStartupInfoA >SI
kernel32 GetStartupInfoW >SI
kernel32 GetStdHandle 1
kernel32 GetStringTypeW 4
kernel32 GetSystemDefaultLCID
kernel32 GetSystemDefaultLangID
kernel32 GetSystemDefaultUILanguage
kernel32 GetSystemDirectoryA 2
kernel32 GetSystemDirectoryW 2
kernel32 GetSystemInfo !1
kernel32 GetSystemTime 1
kernel32 GetSystemTimeAsFileTime 1
kernel32 GetSystemTimePreciseAsFileTime 1
kernel32 GetSystemTimes 3
kernel32 GetSystemWindowsDirectoryW 2
kernel32 GetSystemWow64DirectoryA 2
kernel32 GetSystemWow64DirectoryW 2
kernel32 GetTempFileNameA 4
kernel32 GetTempFileNameW 4
kernel32 GetTempPathA 2
kernel32 GetTempPathW 2
kernel32 GetThreadId 1
kernel32 GetThreadLocale
kernel32 GetThreadPreferredUILanguages 4
kernel32 GetThreadPriority 1
kernel32 GetThreadUILanguage
kernel32 GetTickCount
kernel32 GetTickCount64 :q
kernel32 GetTimeFormatW 6
kernel32 GetTimeZoneInformation 1
kernel32 GetTimeZoneInformationForYear 3
kernel32 GetUserDefaultLCID
kernel32 GetUserDefaultLangID
kernel32 GetUserDefaultLocaleName 2
kernel32 GetUserDefaultUILanguage
kernel32 GetVersion
kernel32 GetVersionExA 1
kernel32 GetVersionExW 1
kernel32 GetVolumeInformationW 8
kernel32 GetWindowsDirectoryA 2
kernel32 GetWindowsDirectoryW 2
kernel32 GlobalAddAtomW 1
kernel32 GlobalAlloc 2
kernel32 GlobalDeleteAtom 1
kernel32 GlobalFindAtomW 1
kernel32 GlobalFlags 1
kernel32 GlobalFree 1
kernel32 GlobalHandle 1
kernel32 GlobalLock 1
kernel32 GlobalMemoryStatusEx 1
kernel32 GlobalReAlloc 3
kernel32 GlobalSize 1
kernel32 GlobalUnlock 1
kernel32 HeapAlloc 3
kernel32 HeapCreate 3
kernel32 HeapDestroy 1
kernel32 HeapFree 3
kernel32 HeapReAlloc 4
kernel32 HeapSetInformation 4
kernel32 HeapSize 3
kernel32 HeapValidate 3
kernel32 InitializeCriticalSection !1
kernel32 InitializeCriticalSectionAndSpinCount !2
kernel32 InitializeCriticalSectionEx !3
kernel32 InitializeSListHead !1
kernel32 InterlockedCompareExchange !3
kernel32 InterlockedDecrement !1
kernel32 InterlockedExchange !2
kernel32 InterlockedExchangeAdd !2
kernel32 InterlockedFlushSList !1
kernel32 InterlockedIncrement !1
kernel32 InterlockedPushEntrySList !2
kernel32 IsDBCSLeadByteEx 2
kernel32 IsDebuggerPresent
kernel32 IsProcessorFeaturePresent 1
kernel32 IsValidCodePage 1
kernel32 IsValidLocale 2
kernel32 IsWow64GuestMachineSupported 2
kernel32 IsWow64Process !2
kernel32 IsWow64Process2 !3
kernel32 LCMapStringW 6
kernel32 LeaveCriticalSection !1
kernel32 LoadLibraryA !1
kernel32 LoadLibraryExA !3
kernel32 LoadLibraryExW !3
kernel32 LoadLibraryW !1
kernel32 LoadResource I 1
kernel32 LocalAlloc 2
kernel32 LocalFileTimeToFileTime 2
kernel32 LocalFree 1
kernel32 LocalLock 1
kernel32 LocalReAlloc 3
kernel32 LocalSize 1
kernel32 LocalUnlock 1
kernel32 LocaleNameToLCID 2
kernel32 LockFile 5
kernel32 LockResource 1
kernel32 MapViewOfFile 5
kernel32 MoveFileA 2
kernel32 MoveFileExA 3
kernel32 MoveFileExW 3
kernel32 MoveFileW 2
kernel32 MulDiv 3
kernel32 MultiByteToWideChar 6
kernel32 OpenMutexW 3
kernel32 OpenProcess 3
kernel32 OutputDebugStringA 1
kernel32 OutputDebugStringW 1
kernel32 PeekNamedPipe 6
kernel32 Process32FirstW 1 =PE32W
kernel32 Process32NextW 1 =PE32W
kernel32 ProcessIdToSessionId 2
kernel32 QueryFullProcessImageNameW 4
kernel32 QueryPerformanceCounter 1
kernel32 QueryPerformanceFrequency 1
kernel32 RaiseException !4
kernel32 ReadFile 4 =OVERLAPPED
kernel32 ReleaseMutex 1
kernel32 ReleaseSemaphore 3
kernel32 RemoveDirectoryA 1
kernel32 RemoveDirectoryW 1
kernel32 RemoveVectoredExceptionHandler =1:1
kernel32 ResetEvent 1
kernel32 ResumeThread 1
kernel32 RtlCaptureContext !1
kernel32 RtlUnwind !4
kernel32 SearchPathW 5 >h
kernel32 SetConsoleCtrlHandler =2:1
kernel32 SetConsoleTitleW 1
kernel32 SetCurrentDirectoryA 1
kernel32 SetCurrentDirectoryW 1
kernel32 SetDefaultDllDirectories 1
kernel32 SetDllDirectoryW 1
kernel32 SetEndOfFile 1
kernel32 SetEnvironmentVariableA 2
kernel32 SetEnvironmentVariableW 2
kernel32 SetErrorMode 1
kernel32 SetEvent 1
kernel32 SetFileAttributesA 2
kernel32 SetFileAttributesW 2
kernel32 SetFileInformationByHandle 4
kernel32 SetFilePointer 4
kernel32 SetFilePointerEx 1 q 2
kernel32 SetFileTime 4
kernel32 SetHandleInformation 3
kernel32 SetLastError 1
kernel32 SetNamedPipeHandleState 4
kernel32 SetProcessShutdownParameters 2
kernel32 SetProcessWorkingSetSize 3
kernel32 SetStdHandle 2
kernel32 SetThreadLocale 1
kernel32 SetThreadPriority 2
kernel32 SetThreadStackGuarantee =1:1
kernel32 SetUnhandledExceptionFilter !1
kernel32 SetWaitableTimer 6
kernel32 SizeofResource I 1
kernel32 Sleep 1
kernel32 SleepEx 2
kernel32 SuspendThread 1
kernel32 SwitchToThread
kernel32 SystemTimeToFileTime 2
kernel32 TerminateProcess 2
kernel32 TerminateThread 2
kernel32 TlsAlloc
kernel32 TlsFree 1
kernel32 TlsGetValue 1
kernel32 TlsSetValue 2
kernel32 TransactNamedPipe 6 =OVERLAPPED
kernel32 TryEnterCriticalSection !1
kernel32 UnhandledExceptionFilter =1:1
kernel32 UnlockFile 5
kernel32 UnmapViewOfFile 1
kernel32 VerSetConditionMask :q q 2
kernel32 VerifyVersionInfoW 2 q
kernel32 VirtualAlloc 4
kernel32 VirtualFree 3
kernel32 VirtualFreeEx 4
kernel32 VirtualProtect 4
kernel32 VirtualQuery !3
kernel32 VirtualQueryEx !4
kernel32 WaitForMultipleObjects 1 #h 2
kernel32 WaitForMultipleObjectsEx 1 #h 3
kernel32 WaitForSingleObject 2
kernel32 WaitForSingleObjectEx 3
kernel32 WaitOnAddress 4
kernel32 WakeByAddressAll 1
kernel32 WakeByAddressSingle 1
kernel32 WideCharToMultiByte 8
kernel32 Wow64DisableWow64FsRedirection =1:1
kernel32 Wow64RevertWow64FsRedirection =1:1
kernel32 WriteConsoleA 5
kernel32 WriteConsoleW 5
kernel32 WriteFile 4 =OVERLAPPED
kernel32 WritePrivateProfileStringA 4
kernel32 WritePrivateProfileStringW 4
kernel32 WriteProfileStringW 3
kernel32 lstrcatA 2
kernel32 lstrcatW 2
kernel32 lstrcmpA 2
kernel32 lstrcmpW 2
kernel32 lstrcmpiA 2
kernel32 lstrcmpiW 2
kernel32 lstrcpyA 2
kernel32 lstrcpyW 2
kernel32 lstrcpynA 3
kernel32 lstrcpynW 3
kernel32 lstrlenA 1
kernel32 lstrlenW 1
mpr WNetCloseEnum 1
mpr WNetEnumResourceW 4
mpr WNetGetConnectionW 3
mpr WNetGetUniversalNameW 4
mpr WNetOpenEnumW 5
msimg32 AlphaBlend 11
msimg32 GradientFill 6
msvcrt _wtoi :c 1
msvcrt abort :c
msvcrt atoi :c 1
msvcrt calloc :c 2
msvcrt free :c 1
msvcrt malloc :c 1
msvcrt memcmp :c 3
msvcrt memcpy :c 3
msvcrt memmove :c 3
msvcrt memset :c 3
msvcrt realloc :c 2
msvcrt strcat :c 2
msvcrt strchr :c 2
msvcrt strcmp :c 2
msvcrt strcpy :c 2
msvcrt strlen :c 1
msvcrt strncmp :c 3
msvcrt strncpy :c 3
msvcrt strrchr :c 2
msvcrt strstr :c 2
msvcrt strtoul :c 1 >h 1
msvcrt wcscat :c 2
msvcrt wcschr :c 2
msvcrt wcscmp :c 2
msvcrt wcscpy :c 2
msvcrt wcslen :c 1
msvcrt wcsncpy :c 3
msvcrt wcsrchr :c 2
msvcrt wcsstr :c 2
ntdll NtCreateFile !11
ntdll NtOpenFile !6
ntdll NtReadFile 4 >IOSB 4
ntdll NtWriteFile 4 >IOSB 4
ntdll RtlNtStatusToDosError 1
ole32 CLSIDFromProgID 2
ole32 CLSIDFromString 2
ole32 CoCreateGuid 1
ole32 CoCreateInstance !5
ole32 CoDisconnectObject =2:0
ole32 CoFreeUnusedLibraries
ole32 CoInitialize 1
ole32 CoInitializeEx 2
ole32 CoInitializeSecurity =9:0
ole32 CoTaskMemAlloc 1
ole32 CoTaskMemFree 1
ole32 CoTaskMemRealloc 2
ole32 PropVariantClear =PV
ole32 CoUninitialize
ole32 CreateILockBytesOnHGlobal =3:80004001
ole32 IIDFromString 2
ole32 IsEqualGUID 2
ole32 OleInitialize 1
ole32 OleUninitialize
ole32 RegisterDragDrop =2:0
ole32 RevokeDragDrop =1:0
ole32 StgCreateDocfileOnILockBytes =4:80004001
ole32 StringFromCLSID 1 >h
ole32 StringFromGUID2 3
oleaut32 GetActiveObject =3:80004001
oleaut32 GetErrorInfo =2:1
oleaut32 LoadTypeLib =2:80004001
oleaut32 LoadTypeLibEx =3:80004001
oleaut32 RegisterTypeLib =3:80004001
oleaut32 SysAllocString 1
oleaut32 SysAllocStringByteLen 2
oleaut32 SysAllocStringLen 2
oleaut32 SysFreeString 1
oleaut32 SysReAllocString =h 1
oleaut32 SysReAllocStringLen =h 2
oleaut32 SysStringByteLen 1
oleaut32 SysStringLen 1
oleaut32 UnRegisterTypeLib =5:80004001
oleaut32 VariantChangeType !4
oleaut32 VariantChangeTypeEx !5
oleaut32 VariantClear !1
oleaut32 VariantCopy !2
oleaut32 VariantCopyInd !2
oleaut32 VariantInit !1
shcore GetDpiForMonitor 4
shcore GetProcessDpiAwareness 2
shcore GetScaleFactorForMonitor 2
shcore SetProcessDpiAwareness 1
shell32 CommandLineToArgvW !2
shell32 DragAcceptFiles 2
shell32 DragFinish 1
shell32 DragQueryFileW 4
shell32 ILFree 1
shell32 IsUserAnAdmin
shell32 SHAppBarMessage 1 =ABD
shell32 SHBrowseForFolderA <BI
shell32 SHBrowseForFolderW <BI
shell32 SHChangeNotify 4
shell32 SHCreateDirectoryExW 3
shell32 SHCreateItemFromParsingName =4:80004001
shell32 SHFileOperationW =SFO
shell32 SHGetDesktopFolder =1:80004001
shell32 SHGetFileInfoW 2 =SFIW zSFIW 1
shell32 SHGetFolderPathA 5
shell32 SHGetFolderPathW 5
shell32 SHGetImageList =3:80004001
shell32 SHGetKnownFolderPath 3 >h
shell32 SHGetPathFromIDListA 2
shell32 SHGetPathFromIDListW 2
shell32 SHGetSpecialFolderLocation 2 >h
shell32 SHGetSpecialFolderPathW 4
shell32 SHGetStockIconInfo 2 =SII
shell32 ShellExecuteA 6
shell32 ShellExecuteExA =SEI
shell32 ShellExecuteExW =SEI
shell32 ShellExecuteW 6
shell32 Shell_NotifyIconW 1 <NIDW
shlwapi PathAddBackslashW 1
shlwapi PathAppendW 2
shlwapi PathCombineW 3
shlwapi PathFileExistsW 1
shlwapi PathRemoveFileSpecW 1
shlwapi SHAutoComplete 2
shlwapi StrStrIW 2
shlwapi StrToIntW 1
ucrtbase __acrt_iob_func :c 1
ucrtbase __p___argc :c
ucrtbase __p___argv !0
ucrtbase __p___wargv !0
ucrtbase __p__commode :c
ucrtbase __p__fmode :c
ucrtbase __setusermatherr =0:0
ucrtbase __stdio_common_vfprintf !0
ucrtbase __stdio_common_vfprintf_s !0
ucrtbase __stdio_common_vfwprintf !0
ucrtbase __stdio_common_vfwprintf_s !0
ucrtbase __stdio_common_vsnprintf_s !0
ucrtbase __stdio_common_vsnwprintf_s !0
ucrtbase __stdio_common_vsprintf !0
ucrtbase __stdio_common_vsprintf_s !0
ucrtbase __stdio_common_vswprintf !0
ucrtbase __stdio_common_vswprintf_s !0
ucrtbase _c_exit :c
ucrtbase _callnewh :c 1
ucrtbase _calloc_base :c 2
ucrtbase _cexit !0
ucrtbase _configthreadlocale :c 1
ucrtbase _configure_narrow_argv :c 1
ucrtbase _configure_wide_argv :c 1
ucrtbase _controlfp_s :c 3
ucrtbase _crt_atexit !0
ucrtbase _errno :c
ucrtbase _execute_onexit_table !0
ucrtbase _exit :c 1
ucrtbase _free_base :c 1
ucrtbase _get_errno :c 1
ucrtbase _get_initial_narrow_environment !0
ucrtbase _get_initial_wide_environment !0
ucrtbase _initialize_narrow_environment :c
ucrtbase _initialize_onexit_table !0
ucrtbase _initialize_wide_environment :c
ucrtbase _initterm !0
ucrtbase _initterm_e !0
ucrtbase _invalid_parameter_noinfo :c
ucrtbase _invalid_parameter_noinfo_noreturn :c
ucrtbase _malloc_base :c 1
ucrtbase _msize :c 1
ucrtbase _realloc_base :c 2
ucrtbase _recalloc :c 3
ucrtbase _register_onexit_function !0
ucrtbase _register_thread_local_exe_atexit_callback =0:0
ucrtbase _seh_filter_dll =0:0
ucrtbase _seh_filter_exe =0:0
ucrtbase _set_app_type :c 1
ucrtbase _set_errno :c 1
ucrtbase _set_fmode :c 1
ucrtbase _set_new_mode :c 1
ucrtbase _strdup :c 1
ucrtbase _stricmp :c 2
ucrtbase _strnicmp :c 3
ucrtbase _wcsdup :c 1
ucrtbase _wcsicmp :c 2
ucrtbase _wcsnicmp :c 3
ucrtbase _wfopen :c 2
ucrtbase _wtoi :c 1
ucrtbase abort :c
ucrtbase atexit !0
ucrtbase atoi :c 1
ucrtbase atol :c 1
ucrtbase calloc :c 2
ucrtbase exit !0
ucrtbase fclose :c 1
ucrtbase fflush :c 1
ucrtbase fgets :c 3
ucrtbase fopen :c 2
ucrtbase fputc :c 2
ucrtbase fputs :c 2
ucrtbase fread :c 4
ucrtbase free :c 1
ucrtbase fwrite :c 4
ucrtbase isalnum :c 1
ucrtbase isalpha :c 1
ucrtbase isdigit :c 1
ucrtbase isspace :c 1
ucrtbase iswalpha :c 1
ucrtbase iswdigit :c 1
ucrtbase iswspace :c 1
ucrtbase malloc :c 1
ucrtbase memcmp :c 3
ucrtbase memcpy :c 3
ucrtbase memcpy_s :c 4
ucrtbase memmove :c 3
ucrtbase memmove_s :c 4
ucrtbase memset :c 3
ucrtbase puts :c 1
ucrtbase rand :c
ucrtbase realloc :c 2
ucrtbase srand :c 1
ucrtbase strcat :c 2
ucrtbase strcat_s :c 3
ucrtbase strchr :c 2
ucrtbase strcmp :c 2
ucrtbase strcpy :c 2
ucrtbase strcpy_s :c 3
ucrtbase strlen :c 1
ucrtbase strncmp :c 3
ucrtbase strncpy :c 3
ucrtbase strncpy_s :c 4
ucrtbase strnlen :c 2
ucrtbase strrchr :c 2
ucrtbase strstr :c 2
ucrtbase strtoul :c 1 >h 1
ucrtbase terminate :c
ucrtbase tolower :c 1
ucrtbase toupper :c 1
ucrtbase towlower :c 1
ucrtbase towupper :c 1
ucrtbase wcscat :c 2
ucrtbase wcscat_s :c 3
ucrtbase wcschr :c 2
ucrtbase wcscmp :c 2
ucrtbase wcscpy :c 2
ucrtbase wcscpy_s :c 3
ucrtbase wcslen :c 1
ucrtbase wcsncpy :c 3
ucrtbase wcsncpy_s :c 4
ucrtbase wcsnlen :c 2
ucrtbase wcsrchr :c 2
ucrtbase wcsstr :c 2
user32 ActivateKeyboardLayout 2
user32 AdjustWindowRectEx 4
user32 AdjustWindowRectExForDpi 5
user32 AllowSetForegroundWindow 1
user32 AppendMenuA 4
user32 AppendMenuW 4
user32 AreDpiAwarenessContextsEqual 2
user32 AttachThreadInput 3
user32 BeginPaint 1 >PS
user32 CallNextHookEx 4
user32 CallWindowProcA !5
user32 CallWindowProcW !5
user32 ChangeWindowMessageFilterEx 4
user32 CharLowerA 1
user32 CharLowerBuffA 2
user32 CharLowerBuffW 2
user32 CharLowerW 1
user32 CharNextA 1
user32 CharNextW 1
user32 CharPrevA 2
user32 CharPrevW 2
user32 CharToOemBuffA 3
user32 CharUpperA 1
user32 CharUpperBuffA 2
user32 CharUpperBuffW 2
user32 CharUpperW 1
user32 CheckDlgButton 3
user32 CheckMenuItem 3
user32 CheckRadioButton 4
user32 ChildWindowFromPoint 1 q
user32 ChildWindowFromPointEx 1 q 1
user32 ClientToScreen 2
user32 CloseClipboard
user32 CloseGestureInfoHandle =1:0
user32 CopyIcon 1
user32 CopyImage 5
user32 CopyRect 2
user32 CreateAcceleratorTableW 2
user32 CreateCaret 4
user32 CreateDialogIndirectParamA 3 Pt 1
user32 CreateDialogIndirectParamW 3 Pt 1
user32 CreateDialogParamA 3 Pt 1
user32 CreateDialogParamW 3 Pt 1
user32 CreateIcon 7
user32 CreateIconIndirect <ICONINFO
user32 CreateMenu
user32 CreatePopupMenu
user32 CreateWindowExA 12
user32 CreateWindowExW 12
user32 DefDlgProcA 1 M
user32 DefDlgProcW 1 M
user32 DefFrameProcW 2 M
user32 DefMDIChildProcW 1 M
user32 DefWindowProcA 1 M
user32 DefWindowProcW 1 M
user32 DeleteMenu 3
user32 DestroyCaret
user32 DestroyCursor 1
user32 DestroyIcon 1
user32 DestroyMenu 1
user32 DestroyWindow 1
user32 DialogBoxIndirectParamA 3 Pt 1
user32 DialogBoxIndirectParamW 3 Pt 1
user32 DialogBoxParamA 3 Pt 1
user32 DialogBoxParamW 3 Pt 1
user32 DispatchMessageA <MSG
user32 DispatchMessageW <MSG
user32 DrawEdge 4
user32 DrawFocusRect 2
user32 DrawFrameControl 4
user32 DrawIcon 4
user32 DrawIconEx 9
user32 DrawMenuBar 1
user32 DrawTextA 5
user32 DrawTextExW 6
user32 DrawTextW 5
user32 EmptyClipboard
user32 EnableMenuItem 3
user32 EnableScrollBar 3
user32 EnableWindow 2
user32 EndDialog 2
user32 EndMenu
user32 EndPaint 1 <PS
user32 EnumChildWindows 1 P2 1
user32 EnumDisplayMonitors 2 P4 1
user32 EnumDisplaySettingsA 3
user32 EnumDisplaySettingsW 3
user32 EnumThreadWindows 1 P2 1
user32 EnumWindows P2 1
user32 EqualRect 2
user32 ExitWindowsEx 2
user32 FillRect 3
user32 FindWindowA 2
user32 FindWindowExA 4
user32 FindWindowExW 4
user32 FindWindowW 2
user32 FrameRect 3
user32 GetActiveWindow
user32 GetAncestor 2
user32 GetAsyncKeyState 1
user32 GetAwarenessFromDpiAwarenessContext 1
user32 GetCapture
user32 GetCaretPos 1
user32 GetClassInfoA 2 >WCA
user32 GetClassInfoExA 2 =WCXA
user32 GetClassInfoExW 2 =WCXW
user32 GetClassInfoW 2 >WCW
user32 GetClassLongW !2
user32 GetClassNameA 3
user32 GetClassNameW 3
user32 GetClientRect 2
user32 GetClipboardData 1
user32 GetCursor
user32 GetCursorPos 1
user32 GetDC 1
user32 GetDCEx 3
user32 GetDesktopWindow
user32 GetDlgCtrlID 1
user32 GetDlgItem 2
user32 GetDlgItemInt 4
user32 GetDlgItemTextA 4
user32 GetDlgItemTextW 4
user32 GetDoubleClickTime
user32 GetDpiForWindow 1
user32 GetFocus
user32 GetForegroundWindow
user32 GetGestureInfo =2:0
user32 GetIconInfo 1 >ICONINFO
user32 GetKeyNameTextW 3
user32 GetKeyState 1
user32 GetKeyboardLayout 1
user32 GetKeyboardLayoutList !2
user32 GetKeyboardLayoutNameW 1
user32 GetKeyboardState 1
user32 GetLastActivePopup 1
user32 GetMenu 1
user32 GetMenuItemCount 1
user32 GetMenuItemID 2
user32 GetMenuItemInfoW 3 =MII
user32 GetMenuState 3
user32 GetMenuStringW 5
user32 GetMessageA =MSG 3
user32 GetMessageExtraInfo
user32 GetMessagePos
user32 GetMessageW =MSG 3
user32 GetMonitorInfoA 2
user32 GetMonitorInfoW 2
user32 GetNextDlgGroupItem 3
user32 GetNextDlgTabItem 3
user32 GetParent 1
user32 GetProcessDefaultLayout 1
user32 GetPropA 2
user32 GetPropW 2
user32 GetQueueStatus 1
user32 GetScrollBarInfo 3
user32 GetScrollInfo 3
user32 GetScrollPos 2
user32 GetScrollRange 4
user32 GetShellWindow
user32 GetSubMenu 2
user32 GetSysColor 1
user32 GetSysColorBrush 1
user32 GetSystemMenu 2
user32 GetSystemMetrics 1
user32 GetSystemMetricsForDpi 2
user32 GetThreadDpiAwarenessContext
user32 GetTopWindow 1
user32 GetUpdateRect 3
user32 GetWindow 2
user32 GetWindowDC 1
user32 GetWindowDpiAwarenessContext 1
user32 GetWindowLongA !2
user32 GetWindowLongW !2
user32 GetWindowPlacement 2
user32 GetWindowRect 2
user32 GetWindowRgn 2
user32 GetWindowTextA 3
user32 GetWindowTextLengthA 1
user32 GetWindowTextLengthW 1
user32 GetWindowTextW 3
user32 GetWindowThreadProcessId 2
user32 HideCaret 1
user32 InflateRect 3
user32 InsertMenuItemW 3 <MII
user32 InsertMenuW 5
user32 IntersectRect 3
user32 InvalidateRect 3
user32 InvalidateRgn 3
user32 IsCharAlphaNumericW 1
user32 IsCharAlphaW 1
user32 IsChild 2
user32 IsDialogMessageA 1 <MSG
user32 IsDialogMessageW 1 <MSG
user32 IsDlgButtonChecked 2
user32 IsIconic 1
user32 IsRectEmpty 1
user32 IsWindow 1
user32 IsWindowEnabled 1
user32 IsWindowUnicode 1
user32 IsWindowVisible 1
user32 IsZoomed 1
user32 KillTimer 2
user32 LoadBitmapW 2
user32 LoadCursorA 2
user32 LoadCursorW 2
user32 LoadIconA 2
user32 LoadIconW 2
user32 LoadImageA 6
user32 LoadImageW 6
user32 LoadKeyboardLayoutW 2
user32 LoadStringA I 3
user32 LoadStringW !4
user32 MapDialogRect 2
user32 MapVirtualKeyW 2
user32 MapWindowPoints 4
user32 MessageBeep 1
user32 MessageBoxA 4
user32 MessageBoxIndirectA <MBP
user32 MessageBoxIndirectW <MBP
user32 MessageBoxW 4
user32 MonitorFromPoint q 1
user32 MonitorFromRect 2
user32 MonitorFromWindow 2
user32 MoveWindow 6
user32 MsgWaitForMultipleObjects !5
user32 MsgWaitForMultipleObjectsEx !5
user32 NotifyWinEvent 4
user32 OemToCharBuffA 3
user32 OffsetRect 3
user32 OpenClipboard 1
user32 PeekMessageA =MSG 4
user32 PeekMessageW =MSG 4
user32 PhysicalToLogicalPoint 2
user32 PostMessageA 1 M
user32 PostMessageW 1 M
user32 PostQuitMessage 1
user32 PostThreadMessageA 4
user32 PostThreadMessageW 4
user32 PtInRect 1 q
user32 RedrawWindow 4
user32 RegisterClassA <WCA
user32 RegisterClassExA <WCXA
user32 RegisterClassExW <WCXW
user32 RegisterClassW <WCW
user32 RegisterClipboardFormatW 1
user32 RegisterWindowMessageA 1
user32 RegisterWindowMessageW 1
user32 ReleaseCapture
user32 ReleaseDC 2
user32 RemoveMenu 3
user32 RemovePropA 2
user32 RemovePropW 2
user32 ReplyMessage 1
user32 ScreenToClient 2
user32 ScrollWindow 5
user32 ScrollWindowEx 8
user32 SendDlgItemMessageA !5
user32 SendDlgItemMessageW !5
user32 SendMessageA 1 M
user32 SendMessageTimeoutA 1 M 2 >h
user32 SendMessageTimeoutW 1 M 2 >h
user32 SendMessageW 1 M
user32 SendNotifyMessageW 1 M
user32 SetActiveWindow 1
user32 SetCapture 1
user32 SetCaretPos 2
user32 SetClassLongA !3
user32 SetClassLongW !3
user32 SetClipboardData 2
user32 SetCursor 1
user32 SetCursorPos 2
user32 SetDlgItemInt 4
user32 SetDlgItemTextA 3
user32 SetDlgItemTextW 3
user32 SetFocus 1
user32 SetForegroundWindow 1
user32 SetGestureConfig =5:0
user32 SetKeyboardState 1
user32 SetLayeredWindowAttributes 4
user32 SetMenu 2
user32 SetMenuItemInfoW 3 <MII
user32 SetParent 2
user32 SetProcessDPIAware
user32 SetProcessDefaultLayout 1
user32 SetPropA 3
user32 SetPropW 3
user32 SetRect 5
user32 SetRectEmpty 1
user32 SetScrollInfo 4
user32 SetScrollPos 4
user32 SetScrollRange 5
user32 SetThreadDesktop 1
user32 SetThreadDpiAwarenessContext 1
user32 SetTimer 3 P4
user32 SetWindowLongA !3
user32 SetWindowLongW !3
user32 SetWindowPlacement 2
user32 SetWindowPos 7
user32 SetWindowRgn 3
user32 SetWindowTextA 2
user32 SetWindowTextW 2
user32 SetWindowsHookExA !4
user32 SetWindowsHookExW !4
user32 ShowCaret 1
user32 ShowOwnedPopups 2
user32 ShowScrollBar 3
user32 ShowWindow 2
user32 ShutdownBlockReasonCreate =2:1
user32 ShutdownBlockReasonDestroy =1:1
user32 SystemParametersInfoA 4
user32 SystemParametersInfoForDpi 5
user32 SystemParametersInfoW 4
user32 TrackMouseEvent =TME
user32 TrackPopupMenu 7
user32 TrackPopupMenuEx 6
user32 TranslateAcceleratorW 2 <MSG
user32 TranslateMDISysAccel 1 <MSG
user32 TranslateMessage <MSG
user32 UnhookWindowsHookEx 1
user32 UnionRect 3
user32 UnregisterClassA 2
user32 UnregisterClassW 2
user32 UpdateWindow 1
user32 ValidateRect 2
user32 WaitForInputIdle 2
user32 WaitMessage
user32 WindowFromPoint q
user32 wsprintfA !0
user32 wsprintfW !0
user32 wvsprintfA !3
user32 wvsprintfW !3
uxtheme BufferedPaintInit
uxtheme BufferedPaintRenderAnimation 2
uxtheme BufferedPaintSetAlpha 3
uxtheme BufferedPaintStopAllAnimations 1
uxtheme BufferedPaintUnInit
uxtheme CloseThemeData 1
uxtheme DrawThemeBackground 6
uxtheme EndBufferedAnimation 2
uxtheme EndBufferedPaint 2
uxtheme GetThemeBackgroundContentRect 6
uxtheme GetThemePartSize 7
uxtheme IsAppThemed
uxtheme IsThemeActive
uxtheme OpenThemeData 2
uxtheme SetWindowTheme 3
version GetFileVersionInfoA 4
version GetFileVersionInfoSizeA 2
version GetFileVersionInfoSizeW 2
version GetFileVersionInfoW 4
version VerQueryValueA 2 >h 1
version VerQueryValueW 2 >h 1
winhttp WinHttpAddRequestHeaders 4
winhttp WinHttpCloseHandle 1
winhttp WinHttpConnect 4
winhttp WinHttpGetIEProxyConfigForCurrentUser >IEPROXY
winhttp WinHttpGetProxyForUrl =4:0
winhttp WinHttpOpen 5
winhttp WinHttpOpenRequest 7
winhttp WinHttpQueryAuthSchemes 4
winhttp WinHttpQueryDataAvailable 2
winhttp WinHttpQueryHeaders 6
winhttp WinHttpQueryOption 4
winhttp WinHttpReadData 4
winhttp WinHttpReceiveResponse 2
winhttp WinHttpSendRequest 7
winhttp WinHttpSetCredentials 6
winhttp WinHttpSetOption 4
winhttp WinHttpSetStatusCallback 1 P5 2
winhttp WinHttpSetTimeouts 5
winhttp WinHttpWriteData 4
winmm PlaySoundA 3
winmm PlaySoundW 3
winmm timeBeginPeriod 1
winmm timeEndPeriod 1
winmm timeGetTime
winmm timeKillEvent 1
winmm timeSetEvent 2 P5 2
wtsapi32 WTSRegisterSessionNotification 2
wtsapi32 WTSUnRegisterSessionNotification 1
";
