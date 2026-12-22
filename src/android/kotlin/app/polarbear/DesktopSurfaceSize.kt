package app.polarbear

/**
 * The largest desktop surface side, in pixels, the GPU can draw into that fits [px].
 *
 * Adreno writes tiles back in blocks of 16x4 pixels, so Mesa refuses a linear
 * buffer without memory for a multiple of 4 rows, and some Qualcomm
 * allocators don't pad an odd height to one. The desktop then has no buffer
 * to draw into and stays black. Split, freeform and Samsung's Flex mode
 * windows can have any height, so the surface gives up the odd 1-3 pixels.
 * Both sides are cut: on a turned display the buffer's rows are the window's
 * columns.
 */
internal fun desktopSurfaceSide(px: Int): Int = px - px % 4
