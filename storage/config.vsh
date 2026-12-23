set SHELL = "/SHELL.VSH";

// example vsh script, the goal for it is to be,
// simple and user friendly like python but keeping,
// some nice syntax such as the bracket use in rust or java

on_event start {
    // on_event is used to define a function that is called when a specific event is triggered.
    // start is the name of the event for when os launches.
    // { } is used to define the scope of the function.
    // The theme is set by the shell (SHELL.VSH imports /THEMES/DARK.VSH),
    // so this file only holds system settings.
    set WALLPAPER_PATH = "/WALLPAPR.JPG"; // a path from the root of the file system, Unix style: / not \
    // sets the default wallpaper: the system's, which each user can replace with their own (Settings, Personalise) and which comes back at sign-out.
    // WALLPAPER_PATH is the system variable for setting the wallpaper; if it isn't set, the desktop is a plain colour.
    set WALLPAPER_POSITION = "WINDOW_FIT";
    // sets the wallpaper position; STRETCH is the default value.
    // the other values are CENTER, TILE, CROP, BASIC, WINDOW_FIT and WINDOW_CENTER:
    // CENTER places the wallpaper in the center of the screen without resizing the image.
    // TILE places the wallpaper in a tiled pattern across the screen, tile pattern repeats so it covers the entire screen.
    // CROP crops the wallpaper to the center of the screen while maintaining the aspect ratio.
    // BASIC places the wallpaper in the center of the screen but doesn't crop it
    // WINDOW_FIT fits the wallpaper to the size of the window while maintaining the aspect ratio.
    // WINDOW_CENTER fits the wallpaper to the center of the window without resizing the image.
    
    set WINDOW_TILES = (2,2); // (columns, rows): 2 tiles across, 2 down. The default is (1,1).
    set WINDOW_TILE_SIZE_RATIO = ([1,1], [1,1]); // the first array is the tiles' width ratios, the second their height ratios. A tile's size is the size of a window placed in it.
    set WINDOW_SNAP = "MAGNETIC"; // how far from a tile's edge a dragged window snaps to it. The default is OFF.
    // MAGNETIC, 40 pixels: the window feels pulled to the nearest tile.
    // STICKY, 20 pixels: the window is gently nudged into place.
    // SLIPPERY, 10 pixels: the window is very slightly nudged into place.
    // OFF, no snapping.
    set WINDOW_STACK = False; // if true (the default), new windows stack on top of each other; if false, each goes into the next free tile.

    set CLIPBOARD_CHANNELS_DEFAULT = "PRIVATE";
    // CLIPBOARD_CHANNELS_DEFAULT sets the channel copied text goes into; if it isn't set, it is "PUBLIC".
    // PUBLIC: kept as plain text, and saved to the clipboard file when its storage is PERMANENT.
    // PRIVATE and SENSITIVE: encrypted with a newly generated key, and kept only in memory.
    // APP_RESTRICTED: like PRIVATE, and only the program that copied it can paste it.
    set CLIPBOARD_LOG_SIZE = 50; // how many earlier copies are kept. The default is 20.
    set CLIPBOARD_LOCATION = "/System/clipboard.dat"; // the clipboard file used while nobody is signed in (a signed-in user's is clipboard.dat in their home folder). The default is none.
    set CLIPBOARD_FILE_SIZE_LIMIT = 2048; // the most the clipboard file holds, in bytes: copies that don't fit aren't saved. The default is 2048.
    set CLIPBOARD_MAX_SIZE = 2048; // meant as the largest single copy kept, in bytes; read but not used yet. The default is 2048.
    set CLIPBOARD_STORAGE_DEFAULT = "PERMANENT"; // how long a copy lasts. The default is PERMANENT.
    // PERMANENT, saved in the clipboard file: copy once, paste many times, across sessions.
    // TRANSIENT, stored in memory. allows for a single copy and multiple pasting within a session.
    // CLEAR, cleared after pasting. allows for a single copy and single pasting.

    // -----| Mesh Offload Policy |-----
    // Controls whether worker threads are offloaded to remote mesh nodes.
    //
    //   "disabled" — offloading is completely off; all work runs locally.
    //                Use this if you want guaranteed local execution or if
    //                the mesh is not available.
    //
    //   "ask"      — the OffloadBroker will surface a desktop notification
    //                before each offload with APPROVE/DENY controls.
    //                Use this for interactive control over what leaves this node.
    //                This is the default.
    //
    //   "always"   — offload eligible threads automatically whenever a capable
    //                peer is available. Best for dedicated compute nodes where
    //                you want maximum mesh utilisation with no prompts.
    //
    // Win32 threads are handled best-effort regardless of this setting — they
    // are never checkpointed and are not retried on failure.
    var MESH_OFFLOAD_POLICY: string = "ask";
    // To change at runtime use the VScript engine or simply edit this file
    // and restart — the value is read live from the engine on every submit.

    // -----| App Placement |-----
    // Which CPUs a native app runs on, chosen by you rather than the app
    // (it beats the app's manifest and its veil_hw_place requests). Each
    // entry names an app by id, with a placement ("performance",
    // "efficiency", "balanced", "default"), CPUs ("2-3", "1,3"), or both.
    // Usually set in your own /home/<you>/user.vsh; HW lists the CPUs and
    // their kinds, HW APPS where placed apps run. For example:
    //   var APP_PLACEMENT = [
    //       { app: "org.veilos.tests.crew_bench_c", cpus: "2-3" },
    //       { app: "org.example.indexer", placement: "efficiency" },
    //   ];
};