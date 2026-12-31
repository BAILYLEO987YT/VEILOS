VEILOS - Virtual Environment Integrated Lightweight Operating System
Version 0.1.0

This is the VEILOS system disk.

  /desktop    what a new user's desktop starts with
  /home       each user's own files
  /system     VEILOS's own Windows DLLs
  /tests      test programs and drivers (only in images made for testing)
  /FONTS      the fonts, with their licences
  /THEMES     colour themes
  /pictures   wallpapers and pictures

To change how VEILOS looks and behaves, read these scripts:

  /config.vsh      system settings, such as tiling and the clipboard
  /SHELL.VSH       the taskbar, menus and the rest of the shell
  /ICONS.VSH       the icons in them
  /LOOK.VSH        title bars, window corners and shadows, buttons, fields and
                   boxes, of the built-in apps and the sign-in screen too
  /SETTINGS.VSH    the plain Settings panel, for safe mode and for when the
                   Settings window's script is broken

The Terminal's window is a script too, /system/apps/terminal/ui.vsh. Restyle
it with your own file, /home/<you>/apps/org.veilos.terminal.vsh; copy
example_override.vsh from the same folder to start.

So is the File Manager's, which programs also open and save files with:
/system/apps/files/ui.vsh. Your own file for it is
/home/<you>/apps/org.veilos.files.vsh.

And Settings: /system/apps/settings/ui.vsh, and your own file for it is
/home/<you>/apps/org.veilos.settings.vsh.

Start with /desktop/Welcome.txt for the basics, or type HELP in the
Terminal for its commands.
