// =============================================================
//  /THEMES/HIGH_CONTRAST.VSH - the high-contrast theme
//
//  White text on black, yellow for what's chosen, as Windows'
//  "High Contrast Black" (now "Night sky"). `high_contrast: true`
//  outlines everything that takes a click, keeps out the accent
//  colour picked for other themes, and gives Windows programs
//  these colours as their system colours (GetSysColor), with
//  SPI_GETHIGHCONTRAST saying it's on. Chosen in Settings,
//  Personalise.
// =============================================================

var HIGH_CONTRAST = {
    high_contrast:  true,
    background:     #000000,   // base window and panel surface
    foreground:     #ffffff,   // primary text
    foreground_dim: #ffffff,   // secondary text: no dimmed grey
    text_disabled:  #3ff23f,   // disabled text is green, as on Windows
    accent:         #ffff00,   // primary action / selection
    accent_hover:   #1aebff,   // hovered: cyan, as Windows' hot track
    accent_press:   #ffff00,
    on_accent:      #000000,   // black text on yellow and cyan
    danger:         #ff6060,
    warning:        #ffff00,
    success:        #3ff23f,
    border:         #ffffff,   // borders, dividers, separators
    surface_raised: #000000,   // menus, dropdowns, cards
    surface_sunken: #000000,   // inputs, wells
    titlebar:       #000000,   // window title bars
    titlebar_text:  #ffff00,
    selection:      #1aebff,   // selected text and items (black on cyan)
    cursor:         #ffffff,
    border_radius:  0,
    font_family:    "default", // the first font loaded from /FONTS
    font_size:      14,
};
