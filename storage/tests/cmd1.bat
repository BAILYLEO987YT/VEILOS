@echo off
rem VEILOS's command prompt (win32/cmd), tested by a batch file:
rem python3 tools/test_rig.py cmd1
setlocal enabledelayedexpansion
set bad=0
set "D=%TEMP%\cmd1 test"
if exist "%D%" rd /s /q "%D%"
md "%D%\one\two"
call :is folders %errorlevel% 0
if not exist "%D%\one\two" call :fail "md makes the folders above too"
cd /d "%D%"
call :is cd "%CD%" "%D%"
call :is dp0 "%~dp0%~nx0" "C:\tests\cmd1.bat"

rem Output to files, and reading them.
echo first line>a.txt
echo second,b c,third>>a.txt
(echo in a group & echo and more) >b.txt 2>&1
set n=0
for /f "usebackq delims=" %%a in ("a.txt") do set /a n+=1
call :is lines %n% 2
for /f "skip=1 tokens=1,3 delims=," %%a in (a.txt) do call :is tokens "%%a %%b" "second third"
set /p first=<a.txt
call :is set/p "%first%" "first line"
for /f "delims=" %%a in ('type b.txt ^| more.nope 2^>nul') do call :fail "a program that isn't there"
for /f %%a in ('type a.txt ^| cmd /c "set /p x=&call echo got"') do call :is pipe %%a got
type nope.txt 2>err.txt
call :is type %errorlevel% 1
set /p err=<err.txt
call :is errors "%err%" "The system cannot find the file specified."

rem Conditions.
if /i "ABC"=="abc" (set r=yes) else (set r=no)
call :is if/i %r% yes
if 10 GTR 9 (set r=numbers) else set r=text
call :is gtr %r% numbers
if not defined NOPE set r=undefined
call :is defined %r% undefined
cmd /c exit 7
call :is exit %errorlevel% 7
cmd /c exit 7
if errorlevel 7 (if not errorlevel 8 set r=seven)
call :is errorlevel %r% seven
cmd /c exit 3 && set r=and || set r=or
call :is or %r% or
ver >nul && set r=and
call :is and %r% and

rem Variables.
set text=Hello World
call :is part "%text:~0,5%-%text:~-5%-%text:World=You%" "Hello-World-Hello You"
set /a sum=(1+2)*3 %% 5 + (1 ^<^< 4)
call :is sum "%sum%" 20
set late=before
if 1==1 (
    set late=after
    call :is late "%late% !late!" "before after"
)
setlocal
set text=inside
endlocal
call :is endlocal "%text%" "Hello World"

rem FOR.
set all=
for %%i in (a "b c" d) do set all=!all!%%~i.
call :is for "%all%" "a.b c.d."
set all=
for /l %%i in (5,-2,1) do set all=!all!%%i
call :is for/l %all% 531
set all=
for %%f in (*.txt) do set all=!all! %%~nf
call :is wildcard "%all%" " a b err"
set all=
for /d %%f in (*) do set all=!all!%%f
call :is for/d "%all%" one
set n=0
for /r . %%f in (*.txt) do set /a n+=1
call :is for/r %n% 3

rem Files.
copy /y a.txt one\copy.txt >nul
fc.nope 2>nul
call :is "no program" %errorlevel% 9009
ren one\copy.txt *.bak
if not exist one\copy.bak call :fail ren
move /y one\copy.bak one\two >nul
if not exist one\two\copy.bak call :fail move
for /f "delims=" %%a in ('dir /b /s one\*.bak') do call :is dir/s "%%~nxa" copy.bak
del /q one\two\copy.bak
if exist one\two\copy.bak call :fail del
pushd one
call :is pushd "%CD%" "%D%\one"
popd
call :is popd "%CD%" "%D%"

rem Other batch files, and programs by the names Windows has them at.
echo @echo %%~1 %%2>sub.bat
echo @exit /b 5 >>sub.bat
for /f "delims=" %%a in ('sub "x y" z') do call :is "batch file" "%%a" "x y z"
call sub.bat 1 2 >nul
call :is exit/b %errorlevel% 5
if exist C:\System32 goto :really
%windir%\System32\cmd.exe /d /c exit 4
call :is System32 %errorlevel% 4
C:\Sysnative\cmd.exe /d /c exit 6
call :is Sysnative %errorlevel% 6
:really
echo %ComSpec%| find.nope 2>nul
"%ComSpec%" /d /c "echo quoted "a b"">q.txt
set /p q=<q.txt
call :is quotes "%q:"=.%" "quoted .a b."

rem VEILOS's own commands: those that only say something, and no others.
echo one>"v 1.txt"
cp "v 1.txt" v2.txt >nul
for /f "delims=" %%a in ('cat v2.txt') do call :is "cp and cat" "%%a" one
rm "v 1.txt"
if exist "v 1.txt" call :fail rm
for /f "tokens=1" %%a in ('ls v2.txt ^| more.nope 2^>nul') do call :fail "ls to a program that isn't there"
set n=
for /f "tokens=1" %%a in ('free') do set n=%%a
if not defined n call :fail "free says something"
for %%c in ("useradd x" "reboot" "driver" "net set dhcp" "temps save") do call :mustnot %%c

cd /d "%TEMP%"
rd /s /q "%D%"
if exist "%D%" call :fail rd
if %bad%==0 (echo cmd1: all passed) else echo cmd1: %bad% failed
exit /b %bad%

:is
if "%~2"=="%~3" exit /b 0
echo cmd1: %~1 is "%~2", not "%~3"
set /a bad+=1
exit /b 1
:mustnot
%~1 2>nul
if %errorlevel%==1 exit /b 0
call :fail "%~1 is not for programs"
exit /b 1
:fail
echo cmd1: failed: %~1
set /a bad+=1
exit /b 1
