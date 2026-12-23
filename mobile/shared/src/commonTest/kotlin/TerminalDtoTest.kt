package com.github.sdgoij.winter

import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertNull

class TerminalDtoTest {
    @Test
    fun snapshotJsonPreservesGraphemeSpansAndOverlays() {
        val snapshot = parseSnapshot(
            """
            {
              "width": 8,
              "height": 1,
              "top": 0,
              "document_height": 1,
              "rows": [
                {
                  "document_row": 0,
                  "runs": [
                    {
                      "column": 0,
                      "cells": 6,
                      "text": "中🙂é",
                      "graphemes": [
                        {"text": "中", "column": 0, "cells": 2},
                        {"text": "🙂", "column": 2, "cells": 2},
                        {"text": "é", "column": 4, "cells": 2}
                      ],
                      "hyperlink": null,
                      "attribute": {
                        "foreground": {"Index256": 7},
                        "background": "Default",
                        "underline_color": "Default",
                        "underline_style": "NoUnderline",
                        "intense": false,
                        "faint": false,
                        "italic": false,
                        "blinking": false,
                        "invisible": false,
                        "crossed_out": false,
                        "reverse_video": false,
                        "protected": false,
                        "top_gridline": false,
                        "bottom_gridline": false,
                        "left_gridline": false,
                        "right_gridline": false
                      }
                    }
                  ],
                  "wrapped": false
                }
              ],
              "marks": [{"row": 0, "error": true}],
              "cursor": {
                "column": 4,
                "row": 0,
                "visible": true,
                "shape": "FullBox",
                "shape_explicit": true,
                "blinking": false
              },
              "focused": true,
              "selection": {
                "anchor": {"column": 0, "row": 0},
                "end": {"column": 2, "row": 0},
                "block": false
              },
              "selected_text": "中🙂"
            }
            """,
        )

        val run = snapshot.rows.single().runs.single()
        assertEquals(listOf("中", "🙂", "é"), run.graphemes.map { it.text })
        assertEquals(listOf(0, 2, 4), run.graphemes.map { it.column })
        assertEquals(listOf(2, 2, 2), run.graphemes.map { it.cells })
        assertEquals(Color.Index256(7), run.attribute.foreground)
        assertEquals(UnderlineStyle.NoUnderline, run.attribute.underline_style)
        assertEquals(CursorShape.FullBox, snapshot.cursor.shape)
        assertEquals(true, snapshot.cursor.visible)
        assertEquals(Cell(column = 0, row = 0), snapshot.selection?.anchor)
        assertEquals(Cell(column = 2, row = 0), snapshot.selection?.end)
        assertEquals("中🙂", snapshot.selected_text)
        assertEquals(true, snapshot.marks.single().error)
    }

    @Test
    fun colorTableJsonPreservesNullEntriesAndTaggedColors() {
        val table = parseColorTable(
            """
            {
              "entries": [
                null,
                "Default",
                {"Index16": 1},
                {"Rgb": {"red": 1, "green": 2, "blue": 3}}
              ],
              "aliases": {
                "default_foreground": 3,
                "default_background": 0,
                "frame_foreground": 2,
                "frame_background": 1
              }
            }
            """,
        )

        assertNull(table.entries[0])
        assertEquals(Color.Default, table.entries[1])
        assertEquals(Color.Index16(1), table.entries[2])
        assertEquals(Color.Rgb(1, 2, 3), table.entries[3])
        assertEquals(3, table.aliases.default_foreground)
        assertEquals(0, table.aliases.default_background)
        assertEquals(2, table.aliases.frame_foreground)
        assertEquals(1, table.aliases.frame_background)
    }

    @Test
    fun snapshotJsonParsesOptionalImageBand() {
        val snapshot = parseSnapshot(
            """
            {
              "width": 4,
              "height": 2,
              "top": 0,
              "document_height": 2,
              "rows": [
                {
                  "document_row": 0,
                  "runs": [],
                  "wrapped": false,
                  "image": {
                    "cell_size": [2, 1],
                    "column_begin": 1,
                    "column_end": 3,
                    "pixel_width": 4,
                    "pixels": [4294967295, 0, 255, 16711680],
                    "revision": 9
                  }
                },
                {
                  "document_row": 1,
                  "runs": [],
                  "wrapped": false,
                  "image": null
                }
              ],
              "marks": [],
              "cursor": {
                "column": 0,
                "row": 0,
                "visible": false,
                "shape": "Legacy",
                "shape_explicit": false,
                "blinking": false
              },
              "focused": false,
              "selection": null,
              "selected_text": null
            }
            """,
        )

        val band = snapshot.rows[0].image
        assertEquals(2 to 1, band?.cell_size)
        assertEquals(1, band?.column_begin)
        assertEquals(3, band?.column_end)
        assertEquals(4, band?.pixel_width)
        assertEquals(listOf(-1, 0, 255, 16711680), band?.pixels)
        assertEquals(9L, band?.revision)
        assertNull(snapshot.rows[1].image)
    }
}
