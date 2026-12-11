import argparse
import json
import sys


def main(argv=None, store="todos.json"):
    p = argparse.ArgumentParser(prog="todo")
    sub = p.add_subparsers(dest="cmd", required=True)
    sub.add_parser("list")
    args = p.parse_args(argv)
    items = json.load(open(store))
    if args.cmd == "list":
        for i, item in enumerate(items, 1):
            mark = "x" if item["done"] else " "
            print(f"{i}. [{mark}] {item['title']}")


if __name__ == "__main__":
    main(sys.argv[1:])
