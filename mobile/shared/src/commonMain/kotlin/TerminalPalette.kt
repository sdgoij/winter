package com.github.sdgoij.winter

import androidx.compose.ui.graphics.Color as ComposeColor

enum class ColorRole {
    Foreground,
    Background,
    FrameForeground,
    FrameBackground,
}

internal const val CURSOR_COLOR_INDEX = 265
internal const val SELECTION_BACKGROUND_INDEX = 266

internal fun resolveColor(
    color: Color,
    table: ColorTableDto?,
    role: ColorRole,
    fallback: ComposeColor,
): ComposeColor = resolveColor(color, table, role, fallback, mutableSetOf())

internal fun resolvePaletteEntry(
    index: Int,
    table: ColorTableDto?,
    role: ColorRole,
    fallback: ComposeColor,
): ComposeColor {
    if (table == null) return fallback
    return resolveEntry(index, table, role, fallback, mutableSetOf())
}

private fun resolveColor(
    color: Color,
    table: ColorTableDto?,
    role: ColorRole,
    fallback: ComposeColor,
    visited: MutableSet<Int>,
): ComposeColor {
    if (table == null) return fallback

    return when (color) {
        is Color.Rgb -> ComposeColor(color.red, color.green, color.blue)
        Color.Default -> {
            val index = when (role) {
                ColorRole.Foreground -> table.aliases.default_foreground
                ColorRole.Background -> table.aliases.default_background
                ColorRole.FrameForeground -> table.aliases.frame_foreground
                ColorRole.FrameBackground -> table.aliases.frame_background
            }
            resolveEntry(index, table, role, fallback, visited)
        }
        is Color.Index16 -> resolveEntry(color.index, table, role, fallback, visited)
        is Color.Index256 -> resolveEntry(color.index, table, role, fallback, visited)
    }
}

private fun resolveEntry(
    index: Int,
    table: ColorTableDto,
    role: ColorRole,
    fallback: ComposeColor,
    visited: MutableSet<Int>,
): ComposeColor {
    if (!visited.add(index)) return fallback
    val entry = table.entries.getOrNull(index) ?: return fallback
    return resolveColor(entry, table, role, fallback, visited)
}
