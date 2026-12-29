HORIZON FOR WINDOWS 7 - FIRST RUN
=================================

This is an unofficial community build for 64-bit Windows 7.

IMPORTANT
---------
- You need your own Minecraft: Java Edition 26.4.1 installation.
- Start Minecraft 26.4.1 once in a compatible launcher before running this setup.
- Horizon does not include Minecraft's game JAR, textures, sounds or other Mojang assets.
- This build is not affiliated with Mojang or Microsoft.

INSTALL
-------
1. Run Horizon-Setup.exe.
2. The setup looks for a compatible Minecraft 26.4.1 game folder:
   - %APPDATA%\.tlauncher\legacy\Minecraft\game
   - %APPDATA%\.minecraft
3. If it cannot find one, choose the folder that contains both:
   - versions\26.4.1\26.4.1.jar
   - assets\indexes\<asset-index-id>.json and assets\objects\
4. Setup assembles and verifies the local Horizon resources.
5. Use the Horizon shortcut on your Desktop or Start Menu.

SAVES AND SETTINGS
------------------
Your saves, options and player files are stored in:
%APPDATA%\Horizon\game

The prepared resources and Horizon programs are stored in the installation folder.

REPAIR
------
Run Horizon-Setup.exe again and choose the same installation folder to repair/recreate
the prepared resources. Do not delete your Minecraft launcher assets.

UNINSTALL
---------
Use "Horizon for Windows 7" in Windows Programs and Features, or run Uninstall.exe.
Your worlds and settings in %APPDATA%\Horizon\game are intentionally kept.

TROUBLESHOOTING
---------------
If setup reports that Minecraft 26.4.1 is missing, install that version and let your
launcher finish downloading its libraries and assets first. Then run setup again.

If the setup fails, keep the full error message and the setup log/console output when
asking for help.
