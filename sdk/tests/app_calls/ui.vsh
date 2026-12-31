// app_calls: a field to take the keyboard, and a canvas to click.
var Root: element.column = {
    size:       ("100%", "100%"),
    background: THEME[background],
    flow: { axis: "vertical", justify: "start", align: "stretch", gap: 8, padding: 10 },
};
var Text: element.field = {
    size:       ("100%", 30),
    background: THEME[surface_sunken],
    color:      THEME[foreground],
    padding:    (8, 4),
};
var Area: element.canvas = { size: ("100%", "100% - 38"), background: THEME[surface_raised] };

on_event start {
    var root: element_ref = add element.column(Root, position: (0, 0, 0));
    add element.field(Text, parent: root, id: "text");
    add element.canvas(Area, parent: root, id: "area");
}
