"""A tool that echoes its argument back, outside the Rust registry.

Same vocabulary as the Rust tools on purpose: a neighbour in another language
is not a neighbour, so this file is a decoy the language filter must exclude.
"""


class EchoTool:
    """The tool registered under the name `echo`."""

    def name(self) -> str:
        return "echo"

    def call(self, argument: str) -> str:
        return argument
