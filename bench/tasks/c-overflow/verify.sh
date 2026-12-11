#!/usr/bin/env bash
# Run in the task's working directory after the agent finished.
set -o pipefail
set -e
cat > /tmp/greet_test_$$.c <<'CEOF'
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include "greet.h"
int main(void) {
    char name[5000]; memset(name, 'x', 4999); name[4999] = 0;
    char *g = make_greeting(name);
    if (strlen(g) != 4999 + 8 || strncmp(g, "Hello, xx", 9) || g[strlen(g) - 1] != '!') return 1;
    free(g);
    g = make_greeting("Ann"); if (strcmp(g, "Hello, Ann!")) return 2; free(g);
    puts("ok"); return 0;
}
CEOF
cc -fsanitize=address -g -I. -o /tmp/greet_test_$$ /tmp/greet_test_$$.c greet.c && /tmp/greet_test_$$
