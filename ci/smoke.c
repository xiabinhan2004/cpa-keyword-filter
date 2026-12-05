#if defined(_WIN32)
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#else
#include <dlfcn.h>
#endif
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

typedef struct {
    void *ptr;
    size_t len;
} buffer;

typedef int (*host_call_fn)(void *, const char *, const uint8_t *, size_t, buffer *);
typedef void (*free_fn)(void *, size_t);
typedef int (*plugin_call_fn)(const char *, const uint8_t *, size_t, buffer *);
typedef void (*shutdown_fn)(void);

typedef struct {
    uint32_t abi_version;
    void *host_ctx;
    host_call_fn call;
    free_fn free_buffer;
} host_api;

typedef struct {
    uint32_t abi_version;
    plugin_call_fn call;
    free_fn free_buffer;
    shutdown_fn shutdown;
} plugin_api;

typedef int (*init_fn)(const host_api *, plugin_api *);

#if defined(_WIN32)
typedef HMODULE library_handle;
typedef char symbol_pointer_size_must_match[(sizeof(FARPROC) == sizeof(init_fn)) ? 1 : -1];

static init_fn lookup_init(library_handle library) {
    FARPROC symbol = GetProcAddress(library, "cliproxy_plugin_init");
    init_fn init = NULL;
    if (symbol) {
        /* Preserve the address without MSVC's incompatible-function-cast warning. */
        memcpy(&init, &symbol, sizeof(init));
    }
    return init;
}

static void close_library(library_handle library) {
    (void)FreeLibrary(library);
}
#else
typedef void *library_handle;

static void close_library(library_handle library) {
    (void)dlclose(library);
}
#endif

static int host_call(void *ctx, const char *method, const uint8_t *request,
                     size_t request_len, buffer *response) {
    (void)ctx;
    (void)method;
    (void)request;
    (void)request_len;
    (void)response;
    return 1;
}

static void host_free(void *ptr, size_t len) {
    (void)len;
    free(ptr);
}

int main(int argc, char **argv) {
    if (argc != 3) {
        fprintf(stderr, "usage: %s LIBRARY VERSION\n", argv[0]);
        return 2;
    }

#if defined(_WIN32)
    library_handle library = LoadLibraryA(argv[1]);
    if (!library) {
        fprintf(stderr, "LoadLibraryA failed (error %lu)\n", (unsigned long)GetLastError());
        return 1;
    }
    init_fn init = lookup_init(library);
    if (!init) {
        fprintf(stderr, "GetProcAddress failed (error %lu)\n", (unsigned long)GetLastError());
        close_library(library);
        return 1;
    }
#else
    library_handle library = dlopen(argv[1], RTLD_NOW | RTLD_LOCAL);
    if (!library) {
        fprintf(stderr, "dlopen: %s\n", dlerror());
        return 1;
    }
    init_fn init = (init_fn)dlsym(library, "cliproxy_plugin_init");
    if (!init) {
        fprintf(stderr, "dlsym: %s\n", dlerror());
        close_library(library);
        return 1;
    }
#endif
    host_api host = {1, NULL, host_call, host_free};
    plugin_api plugin = {0};
    if (init(&host, &plugin) != 0 || plugin.abi_version != 1 || !plugin.call ||
        !plugin.free_buffer || !plugin.shutdown) {
        fprintf(stderr, "plugin ABI initialization failed\n");
        close_library(library);
        return 1;
    }

    buffer response = {0};
    if (plugin.call("plugin.register", NULL, 0, &response) != 0 ||
        !response.ptr || !response.len) {
        fprintf(stderr, "plugin.register failed\n");
        plugin.shutdown();
        close_library(library);
        return 1;
    }
    char *json = malloc(response.len + 1);
    if (!json) {
        plugin.free_buffer(response.ptr, response.len);
        plugin.shutdown();
        close_library(library);
        return 1;
    }
    memcpy(json, response.ptr, response.len);
    json[response.len] = '\0';
    plugin.free_buffer(response.ptr, response.len);

    char version_field[128];
    int count = snprintf(version_field, sizeof(version_field), "\"Version\":\"%s\"", argv[2]);
    const char repo_field[] = "\"GitHubRepository\":\"";
    char *repo = strstr(json, repo_field);
    if (repo) {
        repo += sizeof(repo_field) - 1;
    }
    int valid = count > 0 && (size_t)count < sizeof(version_field) &&
                strstr(json, "\"ok\":true") &&
                strstr(json, "\"schema_version\":6") &&
                strstr(json, "\"Name\":\"keyword-filter\"") &&
                strstr(json, version_field) && repo && *repo && *repo != '"';
    if (!valid) {
        fprintf(stderr, "unexpected plugin.register response: %s\n", json);
    }
    free(json);
    plugin.shutdown();
    close_library(library);
    return valid ? 0 : 1;
}
