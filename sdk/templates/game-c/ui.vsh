// The game's window: a line with the score, and a canvas the program draws
// the game into. (sdk/docs/ui.md is the language's reference.)

// The program writes these.
var score:   int    = 0;
var best:    int    = 0;
var message: string = "";

var Root: element.column = {
    size:       ("100%", "100%"),
    background: #14141c,
    flow: { axis: "vertical", justify: "start", align: "stretch", gap: 8, padding: (12, 10) },
};

var Bar: element.row = {
    size: ("100%", 24),
    flow: { axis: "horizontal", justify: "space_between", align: "center", gap: 12 },
};

var Text: element.label = {
    color:       #eaeaf5,
    font_family: THEME[font_family],
    font_size:   15,
};

var Score:   element.label = { ...Text, text: "Score {format(int, score)}", font_weight: 600 };
var Message: element.label = { ...Text, text: "{message}", color: #9696aa };
var Best:    element.label = { ...Text, text: "Best {format(int, best)}" };

// What is left of the window. The program gets its size as an event, and
// again whenever it changes.
var Game: element.canvas = {
    size:          ("100%", "100% - 32"),
    border_radius: 6,
};

on_event start {
    var root: element_ref = add element.column(Root, position: (0, 0, 0));
    var bar: element_ref = add element.row(Bar, parent: root);
    add element.label(Score, parent: bar);
    add element.label(Message, parent: bar);
    add element.label(Best, parent: bar);
    add element.canvas(Game, parent: root, id: "game");
}
