#!/bin/sh
# Build VEILOS's Windows system DLLs and install them into storage/system.
# Run from anywhere: sh win32/build.sh
# On Windows it needs Git Bash and LLVM in Program Files. On Linux it needs
# clang, lld-link, llvm-objdump and python3, and keeps the committed sspicli.dll
# (that one uses the standard library, so it needs the Windows SDK).
# VEILOS_SYSTEM=DIR installs into DIR instead of storage/system.
set -e
# Git Bash would rewrite /flags as paths.
export MSYS_NO_PATHCONV=1
cd "$(dirname "$0")"
SYSTEM=$(mkdir -p "${VEILOS_SYSTEM:=../storage/system}" && cd "$VEILOS_SYSTEM" && pwd)
if [ -d "/c/Program Files/LLVM/bin" ]; then
    LLVM="/c/Program Files/LLVM/bin"
    lld() { "$LLVM/lld-link.exe" "$@"; }
    clangcl() { "$LLVM/clang-cl.exe" "$@"; }
    objdump() { "$LLVM/llvm-objdump.exe" "$@"; }
    crt_forwarders() { python crt_forwarders.py "$(cygpath -w "$LLVM/llvm-objdump.exe")" "$@"; }
    SECUR32=yes
else
    export CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_LINKER=lld-link
    lld() { lld-link "$@"; }
    clangcl() { clang --driver-mode=cl --target=x86_64-pc-windows-msvc "$@"; }
    objdump() { llvm-objdump "$@"; }
    crt_forwarders() { python3 crt_forwarders.py llvm-objdump "$@"; }
    SECUR32=
fi
# /Brepro: the same input gives the same file (no build time in it).
link_dll() { next_base; lld /nologo /Brepro /DLL /NOENTRY /NODEFAULTLIB /MACHINE:X64 /BASE:$BASE "$@"; }
OUT=target/x86_64-pc-windows-msvc/release
# Each DLL's preferred base, so it's at the same address in every process (the
# MSYS2 runtime relies on that, as on Windows): 16 MiB apart from 0x7E0000000000.
# The Cargo-built ones have 0x00..0x09, opengl32 0x0B, d3d9 0x0C, d3d11 0x0D, winmm 0x0E, veil 0x0F, dinput8 0x60, xinput1_4 0x61, d3d10 0x62, dwrite 0x63, mmdevapi 0x64, msctf 0x65, dsound 0x66 and msi 0x67 (their build.rs), secur32 0x0A, and the
# ones made here count on from 0x10.
BASE_N=16
next_base() { BASE=$(printf '0x%x' $((0x7E0000000000 + BASE_N * 0x1000000))); BASE_N=$((BASE_N + 1)); }
cargo build --release
# veil.dll is the native app ABI (NATIVE_ABI_DESIGN.md), not a Windows DLL.
for dll in ntdll kernel32 ucrtbase gdi32 user32 comctl32 shell32 comdlg32 riched20 ws2_32 opengl32 winmm mmdevapi dsound msctf msi d3d9 d3d11 d3d10 dinput8 xinput1_4 dwrite veil; do
    cp "$OUT/$dll.dll" "$SYSTEM/$dll.dll"
done

# msiexec.exe, which is all in msi.dll.
clangcl /nologo /c /O1 /GS- msi/msiexec.c /Fotarget/msiexec.obj
lld /nologo /Brepro /SUBSYSTEM:WINDOWS /ENTRY:start /NODEFAULTLIB /MACHINE:X64 target/msiexec.obj "$OUT/msi.dll.lib" "$OUT/kernel32.dll.lib" /OUT:"$SYSTEM/msiexec.exe"

# wow64.exe, which runs 32-bit programs.
cp "$OUT/wow64.exe" "$SYSTEM/wow64.exe"

# cmd.exe, VEILOS's own command prompt.
cp "$OUT/cmd.exe" "$SYSTEM/cmd.exe"
# And where Windows has PowerShell: VS Code opens its terminal with that when
# nothing else is chosen (cmd/src/main.rs).
mkdir -p "$SYSTEM/WindowsPowerShell/v1.0"
cp "$OUT/cmd.exe" "$SYSTEM/WindowsPowerShell/v1.0/powershell.exe"

# msftedit.dll (and the older riched32.dll): the same rich edit DLL.
cp "$OUT/riched20.dll" "$SYSTEM/msftedit.dll"
cp "$OUT/riched20.dll" "$SYSTEM/riched32.dll"

# msvcrt.dll and vcruntime140(_1).dll: forwarders to ucrtbase.dll, made
# from its export list (no code, no entry point).
mkdir -p target/forwarders
crt_forwarders "$OUT/ucrtbase.dll" target/forwarders
echo "" > target/forwarders/empty.c
clangcl /nologo /c target/forwarders/empty.c /Fotarget/forwarders/empty.obj
for dll in msvcrt vcruntime140 vcruntime140_1; do
    link_dll /DEF:target/forwarders/$dll.def target/forwarders/empty.obj /OUT:target/forwarders/$dll.dll
    cp target/forwarders/$dll.dll "$SYSTEM/$dll.dll"
done

# msimg32.dll: AlphaBlend and TransparentBlt live in gdi32, as on Windows.
printf 'LIBRARY msimg32.dll\nEXPORTS\n    AlphaBlend=gdi32.GdiAlphaBlend\n    TransparentBlt=gdi32.GdiTransparentBlt\n    GradientFill=gdi32.GdiGradientFill\n' > target/forwarders/msimg32.def
link_dll /DEF:target/forwarders/msimg32.def target/forwarders/empty.obj /OUT:target/forwarders/msimg32.dll
cp target/forwarders/msimg32.dll "$SYSTEM/msimg32.dll"

# urlmon.dll, propsys.dll, winspool.drv: the few functions programs reach
# for, kept in kernel32.
fwd() {
    out=$1; shift
    { printf 'LIBRARY %s
EXPORTS
' "$out"; for f in "$@"; do printf '    %s=kernel32.%s
' "$f" "$f"; done; printf '%s' "$EXTRA"; } > "target/forwarders/$out.def"
    link_dll /DEF:"target/forwarders/$out.def" target/forwarders/empty.obj /OUT:"target/forwarders/$out"
    cp "target/forwarders/$out" "$SYSTEM/$out"
   }
# Lines for a .def: each of the names forwarded to one kernel32 function
# (VeilCryptUnsupported for FALSE/NULL calls, VeilErrorNotSupported for those
# answering an error number, VeilCngUnsupported for an NTSTATUS or HRESULT,
# VeilNothingToFree for a 0). Given to fwd as EXTRA.
unsup() {
    target=$1; shift
    for f in "$@"; do printf '    %s=kernel32.%s
' "$f" "$target"; done
}
# advapi32.dll: the registry, tokens, ETW and the rest kernel32 implements.
# Not kept: adding to an ACL in place, services, LSA (claude.exe's sandbox).
EXTRA="$(unsup VeilCryptUnsupported ChangeServiceConfigW EnumServicesStatusExW QueryServiceStatusEx PerfCreateInstance AddAccessAllowedAce AddAccessAllowedAceEx AddAccessDeniedAceEx AddAce     ConvertSecurityDescriptorToStringSecurityDescriptorW CreateProcessWithLogonW        ImpersonateAnonymousToken LookupAccountNameW      SetSecurityDescriptorControl  AddConditionalAce AllocateLocallyUniqueId CreateProcessWithTokenW CryptGetProvParam CryptSetHashParam CryptSignHashW DeregisterEventSource RegisterEventSourceA ReportEventA ImpersonateNamedPipeClient LogonUserW    QueryServiceConfigW QueryServiceStatus     CloseServiceHandle SaferiIsExecutableFileType OpenSCManagerW OpenServiceW)
$(unsup VeilErrorNotSupported RegReplaceKeyW NotifyServiceStatusChangeW SetEntriesInAclA EnumerateTraceGuids PerfDeleteInstance PerfSetCounterRefValue PerfSetCounterSetInfo PerfStartProviderEx PerfStopProvider)
$(unsup VeilCngUnsupported LsaAddAccountRights LsaRemoveAccountRights)
    LsaNtStatusToWinError=kernel32.LsaNtStatusToWinError
    LsaOpenPolicy=kernel32.LsaOpenPolicy
    LsaClose=kernel32.LsaClose
    LsaQueryInformationPolicy=kernel32.LsaQueryInformationPolicy
    LsaFreeMemory=kernel32.LsaFreeMemory
" fwd advapi32.dll DeleteAce GetSidIdentifierAuthority IsTokenRestricted CreateRestrictedToken DuplicateTokenEx CredWriteW CredReadW CredEnumerateW CredDeleteW CredFree CredGetSessionTypes CryptImportKey CryptEncrypt CryptDestroyKey IsValidSid GetLengthSid EqualSid CopySid AllocateAndInitializeSid FreeSid IsWellKnownSid CheckTokenMembership ConvertSidToStringSidA ConvertSidToStringSidW SystemFunction036 CryptAcquireContextA CryptAcquireContextW CryptReleaseContext CryptGenRandom DuplicateToken SetTokenInformation SetThreadToken ImpersonateLoggedOnUser ImpersonateSelf AccessCheck \
    CryptCreateHash CryptHashData CryptGetHashParam CryptDestroyHash CreateProcessAsUserW DecryptFileW DuplicateEncryptionInfoFile GetFileSecurityW     GetSecurityDescriptorOwner GetTokenInformation GetUserNameA GetUserNameW IsTextUnicode OpenProcessToken     OpenThreadToken RevertToSelf AdjustTokenPrivileges LookupPrivilegeValueW LookupPrivilegeValueA LookupAccountSidW InitializeAcl SetFileSecurityW GetKernelObjectSecurity SetKernelObjectSecurity \
    InitializeSecurityDescriptor IsValidAcl GetAce GetAclInformation AddMandatoryAce BuildTrusteeWithSidW BuildExplicitAccessWithNameW BuildSecurityDescriptorW SetEntriesInAclW RegDisablePredefinedCache \
    IsValidSecurityDescriptor GetSecurityDescriptorControl GetSecurityDescriptorDacl \
    GetSecurityDescriptorGroup GetSecurityDescriptorSacl SetSecurityDescriptorDacl SetSecurityDescriptorGroup \
    SetSecurityDescriptorOwner SetSecurityDescriptorSacl GetSidSubAuthority GetSidSubAuthorityCount MapGenericMask \
    GetNamedSecurityInfoW SetNamedSecurityInfoW GetSecurityInfo SetSecurityInfo RegFlushKey RegSetValueExA \
    RegSetValueW RegDeleteKeyW RegEnumKeyW RegRenameKey RegConnectRegistryW RegLoadKeyW RegUnLoadKeyW RegSaveKeyW \
    RegOpenKeyA RegOpenCurrentUser RegDeleteKeyA RegDeleteKeyExA RegDeleteTreeW RegDeleteTreeA RegGetValueA RegQueryValueW \
    RegDeleteValueA RegEnumKeyExA RegEnumValueA RegQueryInfoKeyA \
    RegRestoreKeyW RegSetKeySecurity RegNotifyChangeKeyValue RegCloseKey RegCreateKeyA RegCreateKeyExA RegCreateKeyExW RegCreateKeyW     RegDeleteKeyExW RegDeleteValueW RegEnumKeyExW RegEnumValueW RegGetValueW RegOpenKeyExA RegOpenKeyExW     RegOpenKeyW RegQueryInfoKeyW RegQueryValueExA RegQueryValueExW RegSetKeyValueA RegSetKeyValueW     RegSetValueExW EventActivityIdControl EventEnabled EventProviderEnabled EventRegister     EventSetInformation EventUnregister EventWrite EventWriteEx EventWriteTransfer \
    RegisterTraceGuidsW UnregisterTraceGuids GetTraceLoggerHandle GetTraceEnableFlags GetTraceEnableLevel TraceEvent CreateWellKnownSid \
    ConvertStringSecurityDescriptorToSecurityDescriptorW ConvertStringSecurityDescriptorToSecurityDescriptorA ConvertStringSidToSidW GetSecurityDescriptorLength
EXTRA="$(unsup VeilHresultNotImpl CoInternetCreateSecurityManager CreateUri)
" fwd urlmon.dll FindMimeFromData
# What the Rust toolchain loads besides.
fwd bcryptprimitives.dll ProcessPrng
fwd bcrypt.dll BCryptGenRandom
# A forwarder DLL from its .def: what it doesn't offer yet points at kernel32
# functions that fail plainly (VeilCngUnsupported and friends, toolchain.rs).
fwd_link() {
    link_dll /DEF:"target/forwarders/$1.def" target/forwarders/empty.obj /OUT:"target/forwarders/$1"
    cp "target/forwarders/$1" "$SYSTEM/$1"
}
# bcrypt.dll: random numbers; no algorithms yet.
printf 'LIBRARY bcrypt.dll\nEXPORTS\n    BCryptGenRandom=kernel32.BCryptGenRandom\n' > target/forwarders/bcrypt.dll.def
for f in BCryptCloseAlgorithmProvider BCryptCreateHash BCryptDecrypt BCryptDeriveKey BCryptDestroyHash BCryptDestroyKey BCryptDestroySecret BCryptEncrypt BCryptExportKey BCryptFinalizeKeyPair BCryptFinishHash BCryptGenerateKeyPair BCryptGetProperty BCryptHashData BCryptImportKey BCryptImportKeyPair BCryptOpenAlgorithmProvider BCryptSecretAgreement BCryptSetProperty BCryptSignHash BCryptVerifySignature BCryptGenerateSymmetricKey BCryptDuplicateHash BCryptHash BCryptKeyDerivation BCryptDeriveKeyPBKDF2; do printf '    %s=kernel32.VeilCngUnsupported\n' "$f" >> target/forwarders/bcrypt.dll.def; done
fwd_link bcrypt.dll
# crypt32.dll: the server certificates Schannel hands out, and signed files'
# certificates and PKCS #7 messages, memory stores and certificate chains
# (sspicli keeps them); no system certificate stores yet.
printf 'LIBRARY crypt32.dll\nEXPORTS\n' > target/forwarders/crypt32.dll.def
for f in CertCloseStore CertDuplicateStore CertEnumCertificatesInStore CertFreeCertificateContext CertDuplicateCertificateContext CertFindCertificateInStore CertGetNameStringA CertGetNameStringW CertGetIssuerCertificateFromStore CryptQueryObject CryptMsgGetParam CryptMsgClose CertAddCertificateContextToStore CertCreateCertificateChainEngine CertFreeCertificateChain CertFreeCertificateChainEngine CertGetCertificateChain CertOpenStore CertCreateCertificateContext CertVerifyCertificateChainPolicy CertAddEncodedCertificateToStore CertDuplicateCertificateChain CertVerifyRevocation; do printf '    %s=sspicli.%s\n' "$f" "$f" >> target/forwarders/crypt32.dll.def; done
for f in CertGetEnhancedKeyUsage CertSerializeCertificateStoreElement CryptHashCertificate2 CertNameToStrW CertFindExtension CertFreeCRLContext CertFreeCTLContext CertOpenSystemStoreA CertOpenSystemStoreW CryptDecodeObjectEx CryptStringToBinaryA CryptStringToBinaryW CryptBinaryToStringA CryptBinaryToStringW PFXImportCertStore CertGetCertificateContextProperty CertAddStoreToCollection CertCompareCertificateName CertControlStore CertFindChainInStore CertGetIntendedKeyUsage CertVerifyTimeValidity CryptAcquireCertificatePrivateKey CryptProtectMemory CryptUnprotectMemory CryptVerifyCertificateSignatureEx CertSetCertificateContextProperty CryptDecodeObject CryptFindOIDInfo CertCreateSelfSignCertificate CertStrToNameW CryptEncodeObjectEx CryptExportPublicKeyInfo CryptSignAndEncodeCertificate; do printf '    %s=kernel32.VeilCryptUnsupported\n' "$f" >> target/forwarders/crypt32.dll.def; done
for f in CryptProtectData CryptUnprotectData; do printf '    %s=kernel32.%s\n' "$f" "$f" >> target/forwarders/crypt32.dll.def; done
fwd_link crypt32.dll
# wldap32.dll: no LDAP.
printf 'LIBRARY wldap32.dll\nEXPORTS\n' > target/forwarders/wldap32.dll.def
for f in ldap_bind_s ldap_search_s ldap_set_option ldap_simple_bind_s ldap_unbind_s ldap_msgfree ldap_value_free_len ldap_memfree ber_free; do printf '    %s=kernel32.VeilLdapUnsupported\n' "$f" >> target/forwarders/wldap32.dll.def; done
for f in ldap_err2string ldap_first_attribute ldap_first_entry ldap_get_dn ldap_get_values_len ldap_next_attribute ldap_next_entry ldap_sslinit ldap_init; do printf '    %s=kernel32.VeilCryptUnsupported\n' "$f" >> target/forwarders/wldap32.dll.def; done
fwd_link wldap32.dll
# iphlpapi.dll: interface names have no numbers here (0 is "not found").
printf 'LIBRARY iphlpapi.dll\nEXPORTS\n    if_nametoindex=kernel32.VeilCryptUnsupported\n    if_indextoname=kernel32.VeilCryptUnsupported\n    FreeMibTable=kernel32.VeilNothingToFree\n' > target/forwarders/iphlpapi.dll.def
# The adapters and their addresses; no route or connection tables yet.
unsup VeilErrorNotSupported GetBestInterfaceEx GetExtendedTcpTable GetIpForwardTable2 CancelMibChangeNotify2 ConvertInterfaceIndexToLuid ConvertInterfaceLuidToNameW GetBestRoute2 GetUnicastIpAddressTable NotifyIpInterfaceChange NotifyAddrChange GetAdaptersInfo GetIfTable2 GetInterfaceInfo IpReleaseAddress IpRenewAddress GetIfEntry GetIpAddrTable GetIpForwardTable GetTcpTable GetTcp6Table GetUdpTable >> target/forwarders/iphlpapi.dll.def
printf '    GetNetworkParams=kernel32.GetNetworkParams
    GetAdaptersAddresses=kernel32.GetAdaptersAddresses
    CancelIPChangeNotify=kernel32.VeilCryptUnsupported
' >> target/forwarders/iphlpapi.dll.def
fwd_link iphlpapi.dll
# msvcp140.dll: what C++ programs built with /MD take from the C++ library;
# so far std::uncaught_exceptions, which the C runtime has under another name.
printf 'LIBRARY msvcp140.dll
EXPORTS
    "?uncaught_exceptions@std@@YAHXZ"=ucrtbase.__uncaught_exceptions
' > target/forwarders/msvcp140.dll.def
fwd_link msvcp140.dll
# fwpuclnt.dll (the firewall), netapi32.dll (local users and groups),
# wtsapi32.dll (sessions): claude.exe imports them for its sandbox; none of
# that exists here, and each call says so.
printf 'LIBRARY fwpuclnt.dll\nEXPORTS\n    FwpmFreeMemory0=kernel32.VeilNothingToFree\n' > target/forwarders/fwpuclnt.dll.def
for f in FwpmEngineClose0 FwpmEngineOpen0 FwpmFilterAdd0 FwpmFilterCreateEnumHandle0 FwpmFilterDeleteByKey0 FwpmFilterDestroyEnumHandle0 FwpmFilterEnum0 FwpmSubLayerAdd0 FwpmSubLayerDeleteByKey0 FwpmTransactionAbort0 FwpmTransactionBegin0 FwpmTransactionCommit0; do printf '    %s=kernel32.VeilErrorNotSupported\n' "$f" >> target/forwarders/fwpuclnt.dll.def; done
fwd_link fwpuclnt.dll
printf 'LIBRARY netapi32.dll\nEXPORTS\n    NetApiBufferFree=kernel32.VeilNothingToFree\n' > target/forwarders/netapi32.dll.def
unsup VeilNothingToFree DsRoleFreeMemory NetFreeAadJoinInformation >> target/forwarders/netapi32.dll.def
unsup VeilHresultNotImpl NetGetAadJoinInformation >> target/forwarders/netapi32.dll.def
for f in DsRoleGetPrimaryDomainInformation NetGetJoinInformation NetLocalGroupAdd NetLocalGroupAddMembers NetLocalGroupDel NetLocalGroupGetMembers NetUserAdd NetUserDel NetUserGetInfo NetUserModalsGet NetUserSetInfo; do printf '    %s=kernel32.VeilErrorNotSupported\n' "$f" >> target/forwarders/netapi32.dll.def; done
fwd_link netapi32.dll
printf 'LIBRARY wtsapi32.dll\nEXPORTS\n    WTSFreeMemory=kernel32.VeilNothingToFree\n    WTSQuerySessionInformationW=kernel32.VeilCryptUnsupported\n    WTSRegisterSessionNotification=kernel32.VeilCryptUnsupported\n    WTSUnRegisterSessionNotification=kernel32.VeilCryptUnsupported\n    WTSEnumerateSessionsW=kernel32.VeilCryptUnsupported\n    WTSQueryUserToken=kernel32.VeilCryptUnsupported\n' > target/forwarders/wtsapi32.dll.def
fwd_link wtsapi32.dll
EXTRA="$(unsup VeilCryptUnsupported DeleteProfileW CreateEnvironmentBlock DestroyEnvironmentBlock EnterCriticalPolicySection LeaveCriticalPolicySection)
$(unsup VeilHresultNotImpl CreateAppContainerProfile)
" fwd userenv.dll RegisterGPNotification UnregisterGPNotification GetUserProfileDirectoryW GetProfileType DeriveAppContainerSidFromAppContainerName
# A DLL of one-jump thunks, for exports that must keep Windows' ordinals
# (lld numbers forwarded exports itself): thunk_dll OUT IMPORT_LIB name:ordinal...
# A function without one is numbered from 5001, which no Windows DLL uses.
# name=other:ordinal exports the import library's `other` as `name`.
thunk_dll() {
    out=$1; lib=$2; shift 2
    c=target/forwarders/$out.c
    printf 'LIBRARY %s
EXPORTS
' "$out" > "target/forwarders/$out.def"
    : > "$c"
    free=5000
    for e in "$@"; do
        n=${e%%:*}
        case $e in *:*) ;; *) free=$((free + 1)); e=$n:$free;; esac
        to=${n#*=}; n=${n%%=*}
        printf '__attribute__((naked)) void v_%s(void) { __asm__("jmp *__imp_%s(%%rip)"); }
' "$n" "$to" >> "$c"
        printf '    %s=v_%s @%s
' "$n" "$n" "${e#*:}" >> "target/forwarders/$out.def"
    done
    clangcl /nologo /c /O2 "$c" /Fo"target/forwarders/$out.obj"
    link_dll /DEF:"target/forwarders/$out.def"         "target/forwarders/$out.obj" "$OUT/$lib" /OUT:"target/forwarders/$out"
    cp "target/forwarders/$out" "$SYSTEM/$out"
}
# oleaut32.dll: imported by number.
thunk_dll oleaut32.dll kernel32.dll.lib SysAllocString:2 SysAllocStringLen:4 SysFreeString:6 SysStringLen:7 VariantInit:8 VariantClear:9 VariantCopy:10 SafeArrayCreate:15 SafeArrayDestroy:16 SafeArrayGetDim:17 SafeArrayGetElemsize:18 SafeArrayGetUBound:19 SafeArrayGetLBound:20 SafeArrayLock:21 SafeArrayUnlock:22 SafeArrayAccessData:23 SafeArrayUnaccessData:24 SafeArrayGetElement:25 SafeArrayPutElement:26 SafeArrayCopy:27 SafeArrayGetVartype:77 SysStringByteLen:149 SysAllocStringByteLen:150 LoadRegTypeLib:162 SafeArrayCreateVector:411 GetActiveObject=VeilHresultNotImpl:35 VariantTimeToSystemTime:185 GetErrorInfo:200 SetErrorInfo:201 VarBstrCat:313 VarBstrCmp:314 \
    SysReAllocStringLen:5 VariantCopyInd:11 VariantChangeType:12 VariantChangeTypeEx:147 SafeArrayPtrOfIndex:148 LoadTypeLib=VeilHresultNotImpl:161 RegisterTypeLib=VeilHresultNotImpl:163 \
    LoadTypeLibEx=VeilHresultNotImpl:183 UnRegisterTypeLib=VeilHresultNotImpl:186
# ole32.dll: COM's basics from kernel32; OLE's clipboard and drag-and-drop
# from user32 (ole.rs), where the windows and the clipboard are.
EXTRA="$(unsup VeilHresultNotImpl CreateStreamOnHGlobal GetHGlobalFromStream CoGetInterfaceAndReleaseStream CoMarshalInterThreadInterfaceInStream \
    CoRegisterInitializeSpy CoRevokeInitializeSpy CoRegisterMessageFilter CoAllowSetForegroundWindow CoSetProxyBlanket CreateILockBytesOnHGlobal \
    GetHGlobalFromILockBytes StgCreateDocfileOnILockBytes PropVariantCopy RoGetAgileReference \
    CoGetObject CoMarshalInterface CoUnmarshalInterface CreateBindCtx StgOpenStorageOnILockBytes)
$(unsup VeilNothingToFree CoFreeUnusedLibrariesEx CoFreeUnusedLibraries CoDisconnectObject)
$(unsup VeilCryptUnsupported OleDuplicateData)
$(for f in RegisterDragDrop RevokeDragDrop DoDragDrop OleSetClipboard OleGetClipboard OleFlushClipboard OleIsCurrentClipboard ReleaseStgMedium; do printf '    %s=user32.%s\n' "$f" "$f"; done)
" fwd ole32.dll CoCreateGuid CoCreateInstance CoInitializeEx CoUninitialize CoTaskMemFree CoCreateFreeThreadedMarshaler \
    CoInitialize OleInitialize OleUninitialize CoGetClassObject CoGetMalloc CoTaskMemAlloc CoTaskMemRealloc PropVariantClear CoWaitForMultipleHandles StringFromGUID2 CLSIDFromString IIDFromString StringFromCLSID CoGetApartmentType CLSIDFromProgID IsEqualGUID CoIncrementMTAUsage CoDecrementMTAUsage
fwd authz.dll AuthzInitializeResourceManager AuthzFreeResourceManager AuthzInitializeContextFromSid AuthzFreeContext AuthzAccessCheck
fwd version.dll GetFileVersionInfoSizeW GetFileVersionInfoSizeA GetFileVersionInfoW GetFileVersionInfoA GetFileVersionInfoSizeExW GetFileVersionInfoExW VerQueryValueW VerQueryValueA
EXTRA="$(unsup VeilHresultNotImpl InitPropVariantFromCLSID InitPropVariantFromStringVector PSCreateMemoryPropertyStore PSFormatForDisplayAlloc PSGetPropertyKeyFromName)
" fwd propsys.dll VariantCompare PSGetPropertyDescriptionListFromString PropVariantToStringVectorAlloc
 EXTRA=
# wsock32.dll: Winsock 1, by number, which ws2_32 carries under the same numbers.
thunk_dll wsock32.dll ws2_32.dll.lib accept:1 bind:2 closesocket:3 connect:4 getpeername:5 getsockname:6 getsockopt:7 htonl:8 htons:9 ioctlsocket:10 inet_addr:11 inet_ntoa:12 listen:13 ntohl:14 ntohs:15 recv:16 recvfrom:17 select:18 send:19 sendto:20 setsockopt:21 shutdown:22 socket:23 gethostbyaddr:51 gethostbyname:52 getprotobyname:53 getprotobynumber:54 getservbyname:55 getservbyport:56 gethostname:57 WSAGetLastError:111 WSASetLastError:112 WSAStartup:115 WSACleanup:116 __WSAFDIsSet:151
# KernelBase.dll: on Windows most of kernel32 lives there; here it's the
# other way round, every kernel32 export forwarded (Cygwin loads it by name).
{ printf 'LIBRARY KernelBase.dll\nEXPORTS\n'
  objdump -p "$OUT/kernel32.dll" | awk '/^ *[0-9]+ +0x[0-9a-f]+ +[A-Za-z_]/ { print "    " $3 "=kernel32." $3 }'
} > target/forwarders/KernelBase.dll.def
# With a version (kernel32's build.rs makes it): programs ask it for Windows'.
link_dll /DEF:target/forwarders/KernelBase.dll.def target/forwarders/empty.obj target/version/KernelBase.res /OUT:target/forwarders/KernelBase.dll
cp target/forwarders/KernelBase.dll "$SYSTEM/KernelBase.dll"
# dbghelp.dll (symbols, minidumps): not here. (winmm.dll is a crate of its own.)
{ printf 'LIBRARY dbghelp.dll
EXPORTS
'; unsup VeilNothingToFree SymGetOptions SymSetOptions; unsup VeilCryptUnsupported MiniDumpWriteDump StackWalk64 SymCleanup SymFromAddr SymFunctionTableAccess64 SymGetLineFromAddr64 SymGetModuleBase64 SymGetModuleInfo64 SymGetModuleInfoW64 SymGetSearchPathW SymInitialize SymSetSearchPathW SymSrvGetFileIndexInfo; } > target/forwarders/dbghelp.dll.def
fwd_link dbghelp.dll
# dxgi.dll: DXGI lives in d3d11.dll (one device object answers to both).
printf 'LIBRARY dxgi.dll
EXPORTS
    CreateDXGIFactory=d3d11.CreateDXGIFactory
    CreateDXGIFactory1=d3d11.CreateDXGIFactory1
    CreateDXGIFactory2=d3d11.CreateDXGIFactory2
    DXGIGetDebugInterface1=d3d11.DXGIGetDebugInterface1
    DXGIDeclareAdapterRemovalSupport=d3d11.DXGIDeclareAdapterRemovalSupport
' > target/forwarders/dxgi.dll.def
fwd_link dxgi.dll
# OpenTTD's: imm32.dll (no input method editors: no contexts), usp10.dll
# (Uniscribe: E_NOTIMPL, so text is laid out by the program itself),
# winhttp.dll (no HTTP: no session).
printf 'LIBRARY imm32.dll
EXPORTS
' > target/forwarders/imm32.dll.def
for f in ImmGetContext ImmReleaseContext ImmGetCompositionStringW ImmSetCompositionWindow ImmSetCandidateWindow ImmNotifyIME ImmGetProperty ImmGetDefaultIMEWnd ImmAssociateContext ImmAssociateContextEx ImmIsIME ImmGetOpenStatus ImmSetOpenStatus ImmGetCompositionStringA ImmSetCompositionFontW ImmGetConversionStatus ImmSetConversionStatus ImmGetIMEFileNameW; do printf '    %s=kernel32.VeilCryptUnsupported
' "$f" >> target/forwarders/imm32.dll.def; done
fwd_link imm32.dll
printf 'LIBRARY usp10.dll
EXPORTS
' > target/forwarders/usp10.dll.def
for f in ScriptItemize ScriptLayout ScriptShape ScriptPlace ScriptGetLogicalWidths ScriptBreak ScriptFreeCache ScriptStringAnalyse ScriptStringFree ScriptStringOut ScriptTextOut ScriptGetProperties ScriptGetFontProperties ScriptGetCMap ScriptCacheGetHeight ScriptIsComplex ScriptXtoCP ScriptCPtoX; do printf '    %s=kernel32.VeilHresultNotImpl
' "$f" >> target/forwarders/usp10.dll.def; done
fwd_link usp10.dll
printf 'LIBRARY winhttp.dll
EXPORTS
' > target/forwarders/winhttp.dll.def
for f in WinHttpDetectAutoProxyConfigUrl WinHttpOpen WinHttpConnect WinHttpOpenRequest WinHttpSendRequest WinHttpReceiveResponse WinHttpQueryDataAvailable WinHttpReadData WinHttpQueryHeaders WinHttpSetTimeouts WinHttpCrackUrl WinHttpAddRequestHeaders WinHttpSetOption WinHttpQueryOption WinHttpGetProxyForUrl WinHttpGetIEProxyConfigForCurrentUser WinHttpWriteData WinHttpQueryAuthSchemes WinHttpSetCredentials; do printf '    %s=kernel32.VeilCryptUnsupported
' "$f" >> target/forwarders/winhttp.dll.def; done
printf '    WinHttpCloseHandle=kernel32.VeilNothingToFree
    WinHttpSetStatusCallback=kernel32.VeilNothingToFree
' >> target/forwarders/winhttp.dll.def
unsup VeilErrorNotSupported WinHttpCreateProxyResolver WinHttpGetProxyForUrlEx WinHttpGetProxyResult >> target/forwarders/winhttp.dll.def
unsup VeilNothingToFree WinHttpFreeProxyResult >> target/forwarders/winhttp.dll.def
fwd_link winhttp.dll
echo "installed: $(ls "$SYSTEM" | tr '\n' ' ')"

# sspicli.dll: Schannel over rustls (win32/secur32). It uses the standard
# library (and crates from crates.io), so it's built on its own, outside this
# folder: the kernel's .cargo/config.toml (build-std) would apply to anything
# below the repository. Without the Windows SDK: secur32/build_linux.sh.
if [ -n "$SECUR32" ]; then
    SECUR32_WORK="${TEMP:-/tmp}/veilos-secur32"
    rm -rf "$SECUR32_WORK/src" "$SECUR32_WORK/revocation"
    mkdir -p "$SECUR32_WORK"
    cp -r secur32/Cargo.toml secur32/Cargo.lock secur32/src secur32/revocation "$SECUR32_WORK/"
    (cd "$SECUR32_WORK" && RUSTFLAGS="-C link-arg=/BASE:0x7e000a000000" cargo build --release --target x86_64-pc-windows-msvc)
    cp "$SECUR32_WORK/target/x86_64-pc-windows-msvc/release/secur32.dll" "$SYSTEM/sspicli.dll"
elif [ ! -f "$SYSTEM/sspicli.dll" ]; then
    cp ../storage/system/sspicli.dll "$SYSTEM/"
fi

# powrprof.dll: the power questions GPU drivers ask (kernel32's umd.rs).
# Last, so the DLLs before it keep their base addresses.
EXTRA= fwd powrprof.dll PowerDeterminePlatformRole GetPwrCapabilities CallNtPowerInformation
# wintrust.dll: Authenticode checks (sspicli's trust.rs). After powrprof, for
# the same reason.
printf 'LIBRARY wintrust.dll\nEXPORTS\n' > target/forwarders/wintrust.dll.def
for f in WinVerifyTrust WinVerifyTrustEx WTHelperProvDataFromStateData WTHelperGetProvSignerFromChain WTHelperGetProvCertFromChain; do printf '    %s=sspicli.%s\n' "$f" "$f" >> target/forwarders/wintrust.dll.def; done
unsup VeilCryptUnsupported CryptCATAdminAcquireContext CryptCATAdminCalcHashFromFileHandle CryptCATAdminEnumCatalogFromHash CryptCATAdminReleaseCatalogContext CryptCATAdminReleaseContext CryptCATCatalogInfoFromContext >> target/forwarders/wintrust.dll.def
fwd_link wintrust.dll
# shlwapi.dll: paths and strings, and IsOS and QISearch by number.
thunk_dll shlwapi.dll kernel32.dll.lib SHCreateMemStream=VeilCryptUnsupported:12 AssocCreate=VeilHresultNotImpl AssocQueryStringW=VeilHresultNotImpl PathFileExistsW PathFileExistsA PathIsFileSpecW PathFindExtensionW PathFindFileNameW PathRemoveFileSpecW PathAddBackslashW PathRemoveBackslashW StrTrimW SHCreateStreamOnFileEx=VeilHresultNotImpl \
    GetAcceptLanguagesA:14 GetAcceptLanguagesW:15 ConnectToConnectionPoint:168 IUnknown_GetWindow:172 SHLoadIndirectString:487 \
    PathAppendW PathIsRelativeW PathIsNetworkPathW PathIsUNCW PathRemoveExtensionW PathRenameExtensionW PathCombineW PathMatchSpecW \
    SHAutoComplete=VeilHresultNotImpl StrChrW StrChrIW StrRChrW StrToIntW StrCmpIW StrStrIW SHStrDupW QISearch:219 IsOS:437
# secur32.dll: as on Windows, sspicli.dll's functions under the name programs
# use, and the account's name. No logons through the LSA.
{ printf 'LIBRARY secur32.dll\nEXPORTS\n    GetUserNameExW=kernel32.GetUserNameExW\n    GetUserNameExA=kernel32.GetUserNameExA\n    SspiLocalFree=kernel32.LocalFree\n'
  objdump -p "$SYSTEM/sspicli.dll" | awk '/^ *[0-9]+ +0x[0-9a-f]+ +[A-Za-z_]/ && $3 !~ /^(Cert|Crypt|WTHelper|WinVerify|GetUserNameEx)/ { print "    " $3 "=sspicli." $3 }'
  unsup VeilCngUnsupported SspiEncodeAuthIdentityAsStrings LsaConnectUntrusted LsaDeregisterLogonProcess LsaLogonUser LsaLookupAuthenticationPackage
  unsup VeilNothingToFree LsaFreeReturnBuffer SspiFreeAuthIdentity
} > target/forwarders/secur32.dll.def
fwd_link secur32.dll
# dwmapi.dll and uxtheme.dll: the window manager's questions, and that there
# are no themes (user32's absent.rs).
{ printf 'LIBRARY dwmapi.dll\nEXPORTS\n'
  for f in DwmIsCompositionEnabled DwmGetWindowAttribute DwmSetWindowAttribute DwmExtendFrameIntoClientArea DwmGetCompositionTimingInfo DwmDefWindowProc DwmGetColorizationColor; do
      printf '    %s=user32.%s\n' "$f" "$f"
  done
  unsup VeilHresultNotImpl DwmInvalidateIconicBitmaps DwmSetIconicThumbnail
} > target/forwarders/dwmapi.dll.def
fwd_link dwmapi.dll
thunk_dll uxtheme.dll user32.dll.lib IsAppThemed IsThemeActive OpenThemeData CloseThemeData DrawThemeBackground DrawThemeBackgroundEx:47 \
    GetThemeBackgroundContentRect GetThemePartSize SetWindowTheme OpenThemeDataForDpi DrawThemeTextEx BeginBufferedPaint EndBufferedPaint BufferedPaintInit BufferedPaintUnInit \
    BufferedPaintSetAlpha BeginBufferedAnimation EndBufferedAnimation BufferedPaintRenderAnimation BufferedPaintStopAllAnimations
# Hardware and services VEILOS doesn't have (or doesn't give Windows programs
# yet). Browsers name these DLLs and ask before they use one: each call says no
# in its family's way.
none() { # none DLL TARGET names... [-- TARGET names...]...
    out=$1; shift
    { printf 'LIBRARY %s\nEXPORTS\n' "$out"
      target=
      for f in "$@"; do
          case $f in --) target=; continue;; esac
          if [ -z "$target" ]; then target=$f; else printf '    %s=kernel32.%s\n' "$f" "$target"; fi
      done; } > "target/forwarders/$out.def"
    fwd_link "$out"
}
none bthprops.cpl VeilCryptUnsupported BluetoothEnableDiscovery BluetoothEnableIncomingConnections BluetoothFindDeviceClose BluetoothFindFirstDevice BluetoothFindFirstRadio BluetoothFindNextDevice BluetoothFindRadioClose BluetoothIsConnectable \
    -- VeilErrorNotSupported BluetoothGetRadioInfo BluetoothSdpGetAttributeValue BluetoothSdpGetContainerElementData
none cfgmgr32.dll VeilNoConfigManager CM_Get_Child CM_Get_DevNode_Registry_PropertyW CM_Get_DevNode_Status CM_Get_Device_ID_ListW CM_Get_Device_ID_List_SizeW CM_Get_Sibling CM_Open_DevNode_Key CM_Get_DevNode_PropertyW CM_Get_Device_IDW CM_Get_Parent CM_Locate_DevNodeW
none setupapi.dll VeilNoHandle SetupDiCreateDeviceInfoList SetupDiGetClassDevsW SetupDiOpenDevRegKey \
    -- VeilCryptUnsupported SetupDiDestroyDeviceInfoList SetupDiEnumDeviceInfo SetupDiEnumDeviceInterfaces SetupDiGetDeviceInterfaceDetailW SetupDiGetDevicePropertyW SetupDiGetDeviceRegistryPropertyW SetupDiOpenDeviceInfoW SetupDiOpenDeviceInterfaceW
none hid.dll VeilCryptUnsupported HidD_FreePreparsedData HidD_GetAttributes HidD_GetPreparsedData HidD_GetProductString HidD_GetSerialNumberString \
    -- VeilCngUnsupported HidP_GetButtonCaps HidP_GetCaps HidP_GetLinkCollectionNodes HidP_GetScaledUsageValue HidP_GetUsageValue HidP_GetUsagesEx HidP_GetValueCaps
none winusb.dll VeilCryptUnsupported WinUsb_ControlTransfer WinUsb_Free WinUsb_GetAssociatedInterface WinUsb_GetOverlappedResult WinUsb_Initialize WinUsb_ReadPipe WinUsb_ResetPipe WinUsb_SetCurrentAlternateSetting WinUsb_WritePipe
none tbs.dll VeilNoTpm Tbsi_Get_TCG_Log_Ex Tbsi_GetDeviceInfo Tbsip_Submit_Command
none ncrypt.dll VeilNoKeyStorage NCryptDecrypt NCryptDeleteKey NCryptCreateClaim NCryptCreatePersistedKey NCryptExportKey NCryptFinalizeKey NCryptFreeObject NCryptGetProperty NCryptImportKey NCryptIsAlgSupported NCryptOpenKey NCryptOpenStorageProvider NCryptSetProperty NCryptSignHash
none credui.dll VeilErrorNotSupported CredUIPromptForWindowsCredentialsW SspiPromptForCredentialsW
none cryptui.dll VeilCryptUnsupported CryptUIDlgCertMgr CryptUIDlgViewCertificateW
none dhcpcsvc.dll VeilErrorNotSupported DhcpCApiInitialize DhcpRequestParams
none esent.dll VeilNoDatabase JetCloseDatabase JetDetachDatabase2W JetEndSession JetGetSystemParameterW JetAttachDatabase2W JetBeginSessionW JetCloseTable JetCreateInstanceW JetGetTableColumnInfoW JetInit JetMove JetOpenDatabaseW JetOpenTableW JetRetrieveColumn JetSetSystemParameterW JetTerm
none ndfapi.dll VeilHresultNotImpl NdfCloseIncident NdfCreateWebIncident NdfExecuteDiagnosis
none pdh.dll VeilErrorNotSupported PdhAddEnglishCounterW PdhCloseQuery PdhCollectQueryData PdhGetFormattedCounterValue PdhOpenQueryW PdhRemoveCounter
none wevtapi.dll VeilCryptUnsupported EvtCreateBookmark EvtFormatMessage EvtGetChannelConfigProperty EvtGetEventMetadataProperty EvtGetLogInfo EvtGetObjectArrayProperty EvtGetObjectArraySize \
    EvtGetPublisherMetadataProperty EvtNextChannelPath EvtNextEventMetadata EvtNextPublisherId EvtOpenChannelConfig EvtOpenChannelEnum EvtOpenEventMetadataEnum EvtOpenLog EvtOpenPublisherEnum EvtOpenPublisherMetadata EvtSubscribe EvtUpdateBookmark \
    EvtClose EvtCreateRenderContext EvtNext EvtQuery EvtRender
none wininet.dll VeilCryptUnsupported DeleteUrlCacheContainerW FindCloseUrlCache FindFirstUrlCacheEntryA FindNextUrlCacheEntryA InternetCombineUrlW InternetSetCookieExW HttpOpenRequestA HttpQueryInfoA HttpQueryInfoW HttpSendRequestA InternetCloseHandle InternetConnectA InternetOpenA InternetReadFile InternetSetOptionW GetUrlCacheEntryInfoExW \
    -- VeilErrorNotSupported InternetGetCookieEx2 -- VeilNothingToFree InternetFreeCookies \
    -- VeilMinusOne InternetSetStatusCallbackW
none dcomp.dll VeilHresultNotImpl DCompositionCreateDevice3 DCompositionCreateDevice DCompositionCreateSurfaceHandle
none mf.dll VeilHresultNotImpl MFCreateDeviceSource MFEnumDeviceSources
none mfplat.dll VeilHresultNotImpl MFCreateMediaBufferWrapper MFCreateWaveFormatExFromMFMediaType MFInitMediaTypeFromWaveFormatEx MFCreateAlignedMemoryBuffer MFCreateAsyncResult MFCreateAttributes MFCreateDXGIDeviceManager MFCreateDXGISurfaceBuffer MFCreateEventQueue MFCreateMediaEvent MFCreateMediaType MFCreateMemoryBuffer \
    MFCreatePresentationDescriptor MFCreateSample MFCreateStreamDescriptor MFFrameRateToAverageTimePerFrame MFLockDXGIDeviceManager MFSerializeAttributesToStream MFShutdown MFStartup MFTEnumEx MFUnlockDXGIDeviceManager \
    -- MFGetSystemTime MFGetSystemTime
none mfreadwrite.dll VeilHresultNotImpl MFCreateSourceReaderFromMediaSource
# Accessibility: no screen reader asks through these yet.
none oleacc.dll VeilHresultNotImpl AccessibleChildren AccessibleObjectFromWindow CreateStdAccessibleObject LresultFromObject WindowFromAccessibleObject
none uiautomationcore.dll VeilHresultNotImpl UiaDisconnectAllProviders UiaDisconnectProvider UiaGetReservedMixedAttributeValue UiaGetReservedNotSupportedValue UiaHostProviderFromHwnd UiaRaiseAutomationEvent \
    UiaRaiseAutomationPropertyChangedEvent UiaRaiseStructureChangedEvent -- VeilCryptUnsupported UiaLookupId UiaReturnRawElementProvider
# avrt.dll: threads that play sound (win32/kernel32/src/priority.rs).
thunk_dll avrt.dll kernel32.dll.lib AvSetMmThreadCharacteristicsA AvSetMmThreadCharacteristicsW AvSetMmMaxThreadCharacteristicsA AvSetMmMaxThreadCharacteristicsW AvSetMmThreadPriority AvRevertMmThreadCharacteristics AvQuerySystemResponsiveness
# By number: D3D12CreateDevice.
thunk_dll d3d12.dll kernel32.dll.lib D3D12CreateDevice=VeilHresultNotImpl:101
thunk_dll winspool.drv kernel32.dll.lib OpenPrinterW OpenPrinterA ClosePrinter GetPrinterDriverW EnumPrintersW GetDefaultPrinterW DocumentPropertiesW \
    GetPrinterW=VeilCryptUnsupported DeviceCapabilitiesW=VeilMinusOne ordinal203=VeilCryptUnsupported:203
# dinput.dll: DirectInput before 8, which dinput8.dll has too.
printf 'LIBRARY dinput.dll\nEXPORTS\n' > target/forwarders/dinput.dll.def
for f in DirectInputCreateA DirectInputCreateW DirectInputCreateEx DllGetClassObject DllCanUnloadNow; do printf '    %s=dinput8.%s\n' "$f" "$f" >> target/forwarders/dinput.dll.def; done
fwd_link dinput.dll
# xinput1_3.dll and xinput9_1_0.dll: XInput's older names, by Windows' numbers.
thunk_dll xinput1_3.dll xinput1_4.dll.lib XInputGetState:2 XInputSetState:3 XInputGetCapabilities:4 XInputEnable:5 XInputGetDSoundAudioDeviceGuids:6 XInputGetBatteryInformation:7 XInputGetKeystroke:8 XInputGetStateEx:100 XInputWaitForGuideButton:101 XInputCancelGuideButtonWait:102 XInputPowerOffController:103
thunk_dll xinput9_1_0.dll xinput1_4.dll.lib XInputGetCapabilities:2 XInputGetDSoundAudioDeviceGuids:3 XInputGetState:4 XInputSetState:5
# d3d10core.dll and d3d10_1.dll: Direct3D 10's device is in d3d11.dll, the
# effects and the rest in d3d10.dll.
printf 'LIBRARY d3d10core.dll\nEXPORTS\n    D3D10CoreCreateDevice=d3d11.D3D10CoreCreateDevice\n' > target/forwarders/d3d10core.dll.def
fwd_link d3d10core.dll
printf 'LIBRARY d3d10_1.dll\nEXPORTS\n' > target/forwarders/d3d10_1.dll.def
for f in D3D10CreateDevice1 D3D10CreateDeviceAndSwapChain1; do printf '    %s=d3d11.%s\n' "$f" "$f" >> target/forwarders/d3d10_1.dll.def; done
for f in D3D10CompileEffectFromMemory D3D10CompileShader D3D10CreateBlob D3D10CreateEffectFromMemory D3D10CreateEffectPoolFromMemory D3D10CreateStateBlock D3D10DisassembleEffect D3D10DisassembleShader D3D10GetGeometryShaderProfile D3D10GetInputAndOutputSignatureBlob D3D10GetInputSignatureBlob D3D10GetOutputSignatureBlob D3D10GetPixelShaderProfile D3D10GetShaderDebugInfo D3D10GetVertexShaderProfile D3D10PreprocessShader D3D10ReflectShader D3D10StateBlockMaskDifference D3D10StateBlockMaskDisableAll D3D10StateBlockMaskDisableCapture D3D10StateBlockMaskEnableAll D3D10StateBlockMaskEnableCapture D3D10StateBlockMaskGetSetting D3D10StateBlockMaskIntersect D3D10StateBlockMaskUnion; do printf '    %s=d3d10.%s\n' "$f" "$f" >> target/forwarders/d3d10_1.dll.def; done
fwd_link d3d10_1.dll
# Last, so the DLLs before them keep their base addresses. Camera groups;
# error reports, which go nowhere; name lookups, which ws2_32 does; Direct2D,
# which isn't here yet.
none mfsensorgroup.dll VeilHresultNotImpl MFCreateSensorGroup
none wer.dll VeilHresultNotImpl WerReportAddDump WerReportAddFile WerReportCloseHandle WerReportCreate WerReportSetParameter WerReportSubmit
none dnsapi.dll VeilErrorNotSupported DnsQuery_A DnsQuery_W -- VeilNothingToFree DnsFree
# rpcrt4.dll: UUIDs, and no remote procedure calls (kernel32's uuid.rs).
EXTRA="$(unsup VeilErrorNotSupported I_RpcOpenClientProcess)
" fwd rpcrt4.dll UuidCreate UuidCreateNil UuidIsNil UuidEqual UuidToStringA UuidToStringW UuidFromStringA UuidFromStringW RpcStringFreeA RpcStringFreeW
EXTRA=
# By number: D2D1CreateFactory.
thunk_dll d2d1.dll kernel32.dll.lib D2D1CreateFactory=VeilHresultNotImpl:1
# Dial-up and VPN connections.
none rasapi32.dll VeilErrorNotSupported RasConnectionNotificationW RasDeleteEntryW RasDialW RasEnumConnectionsW RasGetConnectStatusW RasGetCredentialsW RasGetErrorStringW RasHangUpW RasSetCredentialsW RasSetEntryPropertiesW RasValidateEntryNameW
# mpr.dll (network drives, which there aren't), shcore.dll (one 96 dpi for
# every screen) and windowscodecs.dll (WIC, not here yet).
none mpr.dll VeilErrorNotSupported WNetOpenEnumW WNetEnumResourceW WNetCloseEnum WNetGetConnectionW WNetGetUniversalNameW
fwd shcore.dll GetDpiForMonitor GetProcessDpiAwareness SetProcessDpiAwareness GetScaleFactorForMonitor
none windowscodecs.dll VeilHresultNotImpl WICConvertBitmapSource
# combase.dll (what ole32 and the WinRT API sets come from) and psapi.dll
# (kernel32's K32 functions by their old names), for programs that import from
# them by name: VS Code's Copilot runtime does.
fwd combase.dll CoCreateGuid CoCreateInstance CoInitializeEx CoUninitialize CoTaskMemAlloc CoTaskMemRealloc CoTaskMemFree CoGetClassObject CoGetMalloc \
    CoCreateFreeThreadedMarshaler CoWaitForMultipleHandles CoGetApartmentType CoIncrementMTAUsage CoDecrementMTAUsage PropVariantClear \
    StringFromGUID2 CLSIDFromString IIDFromString StringFromCLSID CLSIDFromProgID \
    RoInitialize RoUninitialize RoGetActivationFactory RoActivateInstance RoOriginateError RoOriginateErrorW RoOriginateLanguageException \
    RoGetMatchingRestrictedErrorInfo SetRestrictedErrorInfo GetRestrictedErrorInfo RoFailFastWithErrorContext \
    WindowsCreateString WindowsCreateStringReference WindowsDeleteString WindowsDuplicateString WindowsConcatString WindowsGetStringRawBuffer \
    WindowsGetStringLen WindowsIsStringEmpty WindowsStringHasEmbeddedNull WindowsCompareStringOrdinal
printf 'LIBRARY psapi.dll\nEXPORTS\n' > target/forwarders/psapi.dll.def
for f in EmptyWorkingSet EnumProcessModules EnumProcessModulesEx EnumProcesses GetMappedFileNameW GetModuleBaseNameW GetModuleFileNameExA GetModuleFileNameExW \
    GetModuleInformation GetPerformanceInfo GetProcessImageFileNameA GetProcessImageFileNameW GetProcessMemoryInfo QueryWorkingSetEx; do printf '    %s=kernel32.K32%s\n' "$f" "$f" >> target/forwarders/psapi.dll.def; done
fwd_link psapi.dll
# conpty.dll: programs bring Windows Terminal's (VS Code), which talks to
# Windows' console driver. The loader takes this one in its place: the pseudo-
# consoles are kernel32's.
printf 'LIBRARY conpty.dll\nEXPORTS\n' > target/forwarders/conpty.dll.def
for f in Create Resize Close; do printf '    %sPseudoConsole=kernel32.%sPseudoConsole\n    Conpty%sPseudoConsole=kernel32.%sPseudoConsole\n' $f $f $f $f >> target/forwarders/conpty.dll.def; done
printf '    ReleasePseudoConsole=kernel32.VeilNothingToFree\n    ConptyReleasePseudoConsole=kernel32.VeilNothingToFree\n' >> target/forwarders/conpty.dll.def
unsup VeilHresultNotImpl ClearPseudoConsole ConptyClearPseudoConsole ConptyShowHidePseudoConsole ConptyReparentPseudoConsole ConptyCreatePseudoConsoleAsUser ConptyPackPseudoConsole >> target/forwarders/conpty.dll.def
fwd_link conpty.dll
