/* A virtual pointer for the private test compositor. See pointer.py.
 *
 * Usage: pointer SOCKET PID WIDTH HEIGHT
 *
 * It never looks at WAYLAND_DISPLAY. It connects only to the absolute SOCKET it
 * is given, and only stays if process PID serves it, so events can't reach any
 * other desktop. Commands on stdin, one per line, are each answered with "ok"
 * once the compositor has handled them. All pressed buttons are released on exit.
 */
#define _GNU_SOURCE
#include <errno.h>
#include <linux/input-event-codes.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/socket.h>
#include <time.h>
#include <wayland-client.h>

#include "virtual-pointer.h"

/* What one notch of an ordinary mouse wheel sends, as in libinput. */
#define NOTCH 15

static const uint32_t buttons[] = {BTN_LEFT, BTN_MIDDLE, BTN_RIGHT, BTN_SIDE, BTN_EXTRA};
#define BUTTONS (sizeof buttons / sizeof *buttons)

static struct zwlr_virtual_pointer_manager_v1 *manager;

static void global(void *data, struct wl_registry *registry, uint32_t name,
                   const char *interface, uint32_t version) {
    if (!strcmp(interface, zwlr_virtual_pointer_manager_v1_interface.name))
        manager = wl_registry_bind(registry, name, &zwlr_virtual_pointer_manager_v1_interface, 1);
}

static void global_remove(void *data, struct wl_registry *registry, uint32_t name) {}

static const struct wl_registry_listener listener = {global, global_remove};

static uint32_t now(void) {
    struct timespec t;
    clock_gettime(CLOCK_MONOTONIC, &t);
    return t.tv_sec * 1000 + t.tv_nsec / 1000000;
}

static int fail(const char *what) {
    fprintf(stderr, "pointer: %s\n", what);
    return 1;
}

int main(int argc, char **argv) {
    if (argc != 5 || argv[1][0] != '/')
        return fail("usage: pointer /ABSOLUTE/SOCKET PID WIDTH HEIGHT");
    long pid = atol(argv[2]);
    unsigned width = atoi(argv[3]), height = atoi(argv[4]);

    struct wl_display *display = wl_display_connect(argv[1]);
    if (!display)
        return fail("cannot connect");
    struct ucred peer;
    socklen_t size = sizeof peer;
    if (getsockopt(wl_display_get_fd(display), SOL_SOCKET, SO_PEERCRED, &peer, &size) || peer.pid != pid)
        return fail("the socket is not served by the test compositor");

    struct wl_registry *registry = wl_display_get_registry(display);
    wl_registry_add_listener(registry, &listener, NULL);
    if (wl_display_roundtrip(display) < 0 || !manager)
        return fail("no virtual pointer support");
    struct zwlr_virtual_pointer_v1 *pointer =
        zwlr_virtual_pointer_manager_v1_create_virtual_pointer(manager, NULL);
    if (wl_display_roundtrip(display) < 0)
        return fail("cannot create a pointer");
    puts("ok");
    fflush(stdout);

    int down[BUTTONS] = {0};
    char line[128];
    while (fgets(line, sizeof line, stdin)) {
        unsigned x, y;
        int n;
        if (sscanf(line, "move %u %u", &x, &y) == 2 && x < width && y < height) {
            zwlr_virtual_pointer_v1_motion_absolute(pointer, now(), x, y, width, height);
        } else if (sscanf(line, "down %d", &n) == 1 && n >= 0 && n < (int)BUTTONS) {
            zwlr_virtual_pointer_v1_button(pointer, now(), buttons[n], WL_POINTER_BUTTON_STATE_PRESSED);
            down[n] = 1;
        } else if (sscanf(line, "up %d", &n) == 1 && n >= 0 && n < (int)BUTTONS) {
            zwlr_virtual_pointer_v1_button(pointer, now(), buttons[n], WL_POINTER_BUTTON_STATE_RELEASED);
            down[n] = 0;
        } else if (sscanf(line, "wheel %d", &n) == 1) {
            zwlr_virtual_pointer_v1_axis_source(pointer, WL_POINTER_AXIS_SOURCE_WHEEL);
            zwlr_virtual_pointer_v1_axis_discrete(pointer, now(), WL_POINTER_AXIS_VERTICAL_SCROLL,
                                                  wl_fixed_from_int(n * NOTCH), n);
        } else {
            return fail("bad command");
        }
        zwlr_virtual_pointer_v1_frame(pointer);
        if (wl_display_roundtrip(display) < 0)
            return fail("lost the compositor");
        puts("ok");
        fflush(stdout);
    }
    for (unsigned i = 0; i < BUTTONS; i++)
        if (down[i])
            zwlr_virtual_pointer_v1_button(pointer, now(), buttons[i], WL_POINTER_BUTTON_STATE_RELEASED);
    zwlr_virtual_pointer_v1_frame(pointer);
    zwlr_virtual_pointer_v1_destroy(pointer);
    wl_display_roundtrip(display);
    return 0;
}
