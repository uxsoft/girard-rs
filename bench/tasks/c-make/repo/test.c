#include <assert.h>
#include <stdio.h>
#include "calc.h"
int main(void) { assert(add(2, 3) == 5); assert(mul(3, 4) == 12); puts("tests passed"); return 0; }
