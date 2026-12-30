#!/bin/sh
# Make the test installers beside this: hello-nsis.exe, hello-nsis-32.exe (a
# 32-bit installer), and hello-1.msi,
# hello-2.msi (which replaces 1) and hello-3.msi (which fails near its end, so
# that everything it did has to be undone). They're committed, so that the rig
# doesn't need this. Needs clang, lld-link, llvm-dlltool, makensis (nsis) and
# wixl and msibuild (msitools, wixl).
set -e
cd "$(dirname "$0")"
mkdir -p build
printf 'LIBRARY kernel32.dll\nEXPORTS\n GetStdHandle\n WriteFile\n ExitProcess\n' > build/kernel32.def
llvm-dlltool -m i386:x86-64 -d build/kernel32.def -l build/kernel32.lib
clang --target=x86_64-pc-windows-msvc -O2 -Wall -ffreestanding -c hello.c -o build/hello.obj
lld-link /nologo /Brepro /subsystem:console /entry:start /out:build/hello.exe build/hello.obj build/kernel32.lib
makensis -V2 -NOCD hello.nsi
makensis -V2 -NOCD -DX86 hello.nsi
for n in 1 2 3; do
    v=$n.0.0
    echo "version $v" > "build/v$v.txt"
    sed "s/@VERSION@/$v/g" hello.wxs.in > build/hello.wxs
    cp build/hello.wxs hello.wxs.tmp
    wixl -a x64 -o "hello-$n.msi" hello.wxs.tmp
    rm hello.wxs.tmp
    # A place on the PC's Path (wixl can't say that).
    msibuild "hello-$n.msi" \
        -q "CREATE TABLE \`Environment\` (\`Environment\` CHAR(72) NOT NULL, \`Name\` CHAR(255) NOT NULL LOCALIZABLE, \`Value\` CHAR(255) LOCALIZABLE, \`Component_\` CHAR(72) NOT NULL PRIMARY KEY \`Environment\`)" \
        "INSERT INTO \`Environment\` (\`Environment\`, \`Name\`, \`Value\`, \`Component_\`) VALUES ('Path', '=-*Path', '[~];[INSTALLDIR]', 'Program')" \
        "INSERT INTO \`InstallExecuteSequence\` (\`Action\`, \`Sequence\`) VALUES ('WriteEnvironmentStrings', 5200)" \
        "INSERT INTO \`InstallExecuteSequence\` (\`Action\`, \`Sequence\`) VALUES ('RemoveEnvironmentStrings', 3300)"
done
msibuild hello-3.msi \
    -q "INSERT INTO \`CustomAction\` (\`Action\`, \`Type\`, \`Source\`, \`Target\`) VALUES ('Stop', 19, '', 'Stopped on purpose')" \
    "INSERT INTO \`InstallExecuteSequence\` (\`Action\`, \`Condition\`, \`Sequence\`) VALUES ('Stop', 'NOT REMOVE', 6500)"
rm -rf build .gsf-save*
