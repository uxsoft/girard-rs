CC ?= cc
CFLAGS = -Wall -O2

OBJS = main.o

calc: $(OBJS)
	$(CC) $(CFLAGS) -o $@ $(OBJS)

test_calc: test.o
	$(CC) $(CFLAGS) -o $@ test.o

test: test_calc
	./test_calc

clean:
	rm -f *.o calc test_calc
