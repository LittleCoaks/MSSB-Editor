# Game values

The **Game values** page (`crates/mssb-core/src/values.rs`) lists the constant
number tables of the game's code: ball bounce per stadium, character sizes,
timings and about 2,000 more.

Where a table is and what its numbers are comes from mssb-dtk's source and
symbols, kept in `index/source_<ID>.json`. The numbers are read from the open
game. `game_values.json` gives the best understood tables a title, a sentence
of help and row and column names. Any table downloads as CSV.

## Text tables

An array the decomp declares as `char` is text: the debug menus' labels, the
memory card save's title and the like. Each string is one row, and the page
shows how many bytes it uses and how many it can have. The game stores text as
Shift-JIS, so a Japanese character takes two bytes. What is left of a string's
place is filled with zeros.

## Struct tables

A table of C structs has a row for each struct and a column for each of its
fields, such as `pos.x` or `bonus[1]`. `cstruct.rs` works out where the fields
are from the decomp's declarations. Pointers are left out. A field the source
sets with a macro or a sum is shown and can't be changed. In a folder that
declares the struct in another way than the index, the whole table can't be.

A macro that stands for a whole row, such as
`UI_DESC(1, UI_DESC_HIDDEN, 20, UI_NO_PARENT, 22, 0)`, is read as that row
(`crates/mssb-core/src/cmacro.rs`). A changed argument is changed in the call. For
a value the macro sets itself, such as the position, the call is replaced with
the row written out.

## Names

A number the source writes as a name, such as `CHAR_ID_MARIO`, is picked from a
list. The list holds the enum or the block of `#define`s that the column's names
come from (`crates/mssb-core/src/cnames.rs`), and any number can still be typed.
A decomp folder gets the name in its source. The index keeps the lists, so they
work on an extracted game too. A value the source writes as a plain number shows
as a number, even when a name in the list has the same value.

## Saving changes

On an extracted game a saved table is written into `main.dol` or its REL, and
the original bytes are kept for Restore. In a decomp folder the numbers are
rewritten in the C source, leaving the rest of the file alone. A table whose
source holds `#if` lines or no plain numbers is shown but not editable. Japanese
text is written there as byte escapes.

A disc image is view only.

## Releases

The tables are known for the American, European and Japanese releases, and only while the
executables keep the original layout.

The European game asks at the start whether to run at 50 or 60 Hz. Speeds and times that
count in frames are in it twice, so those tables have rows for both, such as *60 Hz, Arm 10*
and *50 Hz, Arm 10*. Change both to change the game for everyone.

The C source is shared by every release. `#if VERSION` and macros such as
`US_JP(a, b)` give a release its own numbers, and the editor reads and writes
the ones of the release that is open (`crates/mssb-core/src/cver.rs`). A number
the source writes once for several releases changes in all of them. The page
says so above the table when the folder is open as the European or Japanese release, or when
another release has been extracted into it too.

## Refreshing the index

To refresh the index from a decomp checkout, run
`mssbtool editor update-source-index <decomp folder>`. It lists the tables that
could be edited in a decomp folder with the old index and can't with the new one,
so check that list before committing: a cleanup in the decomp can take a table
away.
