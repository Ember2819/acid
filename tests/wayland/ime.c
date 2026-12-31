/* A scripted input method for the private test compositor. See ime.py.
 *
 * Usage: ime SOCKET PID
 *
 * Like pointer.c, it connects only to the absolute SOCKET it is given, and only
 * stays if process PID serves it, so it can't become the input method of any
 * other desktop. Commands on stdin, one per line, are each answered with "ok"
 * once the compositor has handled them. Text is in hexadecimal, "-" if empty.
 * What the compositor says is written to stderr, one event per line.
 */
#define _GNU_SOURCE
#include <poll.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/socket.h>
#include <unistd.h>
#include <wayland-client.h>

#include "input-method.h"

static struct wl_compositor *compositor;
static struct wl_shm *shm;
static struct wl_seat *seat;
static struct zwp_input_method_manager_v2 *manager;
static uint32_t serial; /* The number of done events so far, as commits must state. */

static void global(void *data, struct wl_registry *registry, uint32_t name,
                   const char *interface, uint32_t version) {
    if (!strcmp(interface, wl_compositor_interface.name))
        compositor = wl_registry_bind(registry, name, &wl_compositor_interface, 4);
    else if (!strcmp(interface, wl_shm_interface.name))
        shm = wl_registry_bind(registry, name, &wl_shm_interface, 1);
    else if (!strcmp(interface, wl_seat_interface.name))
        seat = wl_registry_bind(registry, name, &wl_seat_interface, 1);
    else if (!strcmp(interface, zwp_input_method_manager_v2_interface.name))
        manager = wl_registry_bind(registry, name, &zwp_input_method_manager_v2_interface, 1);
}

static void global_remove(void *data, struct wl_registry *registry, uint32_t name) {}

static const struct wl_registry_listener listener = {global, global_remove};

typedef struct zwp_input_method_v2 Method;

static void activate(void *data, Method *m) { fputs("activate\n", stderr); }
static void deactivate(void *data, Method *m) { fputs("deactivate\n", stderr); }
static void surrounding(void *data, Method *m, const char *text, uint32_t cursor, uint32_t anchor) {
    fprintf(stderr, "surrounding %zu %u %u\n", strlen(text), cursor, anchor);
}
static void cause(void *data, Method *m, uint32_t cause) {}
static void content(void *data, Method *m, uint32_t hint, uint32_t purpose) {
    fprintf(stderr, "content %u %u\n", hint, purpose);
}
static void done(void *data, Method *m) { fprintf(stderr, "done %u\n", ++serial); }
static void unavailable(void *data, Method *m) {
    fputs("unavailable\n", stderr);
    exit(1);
}

static const struct zwp_input_method_v2_listener method_listener = {
    activate, deactivate, surrounding, cause, content, done, unavailable,
};

static void rectangle(void *data, struct zwp_input_popup_surface_v2 *popup,
                      int32_t x, int32_t y, int32_t width, int32_t height) {
    fprintf(stderr, "rectangle %d %d %d %d\n", x, y, width, height);
}

static const struct zwp_input_popup_surface_v2_listener popup_listener = {rectangle};

static int fail(const char *what) {
    fprintf(stderr, "ime: %s\n", what);
    return 1;
}

/* Show a candidate window of one plain color. */
static int show_popup(Method *method, int width, int height, uint32_t color) {
    int size = width * height * 4, fd = memfd_create("popup", MFD_CLOEXEC);
    if (fd < 0 || ftruncate(fd, size))
        return 0;
    uint32_t *pixels = mmap(NULL, size, PROT_READ | PROT_WRITE, MAP_SHARED, fd, 0);
    if (pixels == MAP_FAILED)
        return 0;
    for (int i = 0; i < width * height; i++)
        pixels[i] = color;
    struct wl_shm_pool *pool = wl_shm_create_pool(shm, fd, size);
    struct wl_buffer *buffer =
        wl_shm_pool_create_buffer(pool, 0, width, height, width * 4, WL_SHM_FORMAT_XRGB8888);
    struct wl_surface *surface = wl_compositor_create_surface(compositor);
    zwp_input_popup_surface_v2_add_listener(
        zwp_input_method_v2_get_input_popup_surface(method, surface), &popup_listener, NULL);
    wl_surface_attach(surface, buffer, 0, 0);
    wl_surface_damage_buffer(surface, 0, 0, width, height);
    wl_surface_commit(surface);
    close(fd);
    return 1;
}

/* Decode hexadecimal in place. */
static char *decode(char *hex) {
    if (!strcmp(hex, "-"))
        return "";
    char *out = hex;
    unsigned byte;
    for (char *in = hex; sscanf(in, "%2x", &byte) == 1; in += 2)
        *out++ = byte;
    *out = 0;
    return hex;
}

static int command(Method *method, char *line) {
    static char text[8192];
    int begin, end, width, height;
    unsigned color;
    if (sscanf(line, "preedit %d %d %8191s", &begin, &end, text) == 3) {
        zwp_input_method_v2_set_preedit_string(method, decode(text), begin, end);
    } else if (sscanf(line, "string %8191s", text) == 1) {
        zwp_input_method_v2_commit_string(method, decode(text));
    } else if (!strcmp(line, "commit\n")) {
        zwp_input_method_v2_commit(method, serial);
    } else if (sscanf(line, "popup %d %d %x", &width, &height, &color) == 3) {
        return show_popup(method, width, height, color);
    } else {
        return 0;
    }
    return 1;
}

int main(int argc, char **argv) {
    if (argc != 3 || argv[1][0] != '/')
        return fail("usage: ime /ABSOLUTE/SOCKET PID");
    setvbuf(stderr, NULL, _IOLBF, 0);
    struct wl_display *display = wl_display_connect(argv[1]);
    if (!display)
        return fail("cannot connect");
    struct ucred peer;
    socklen_t size = sizeof peer;
    if (getsockopt(wl_display_get_fd(display), SOL_SOCKET, SO_PEERCRED, &peer, &size) || peer.pid != atol(argv[2]))
        return fail("the socket is not served by the test compositor");

    struct wl_registry *registry = wl_display_get_registry(display);
    wl_registry_add_listener(registry, &listener, NULL);
    if (wl_display_roundtrip(display) < 0 || !compositor || !shm || !seat || !manager)
        return fail("no input method support");
    Method *method = zwp_input_method_manager_v2_get_input_method(manager, seat);
    zwp_input_method_v2_add_listener(method, &method_listener, NULL);
    if (wl_display_roundtrip(display) < 0)
        return fail("cannot become the input method");
    puts("ok");
    fflush(stdout);

    /* Commands come one at a time, each after the answer to the last. */
    char line[8300];
    struct pollfd fds[] = {{STDIN_FILENO, POLLIN}, {wl_display_get_fd(display), POLLIN}};
    for (;;) {
        if (wl_display_flush(display) < 0 || poll(fds, 2, -1) < 0)
            return fail("lost the compositor");
        if (fds[1].revents && wl_display_dispatch(display) < 0)
            return fail("lost the compositor");
        if (!fds[0].revents)
            continue;
        if (!fgets(line, sizeof line, stdin))
            break;
        if (!command(method, line))
            return fail("bad command");
        if (wl_display_roundtrip(display) < 0)
            return fail("lost the compositor");
        puts("ok");
        fflush(stdout);
    }
    zwp_input_method_v2_destroy(method);
    wl_display_roundtrip(display);
    return 0;
}
