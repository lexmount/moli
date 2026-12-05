#!/usr/bin/env python3
"""Omit optional unwind tables from aborting Rust crates in Linux releases."""

import os
import sys

compiler, *arguments = sys.argv[1:]
for argument in reversed(arguments):
    if argument.startswith(("panic=", "-Cpanic=", "--codegen=panic=")):
        if argument.endswith("=abort"):
            arguments.extend(("-C", "force-unwind-tables=no"))
        break

os.execvp(compiler, [compiler, *arguments])
