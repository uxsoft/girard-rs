#include <stdlib.h>
#include <string.h>

char *make_greeting(const char *name) {
    char *out = malloc(16);
    strcpy(out, "Hello, ");
    strcat(out, name);
    strcat(out, "!");
    return out;
}
