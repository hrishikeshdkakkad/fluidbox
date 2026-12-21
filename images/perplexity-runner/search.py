"""Retrieve one ranked result set through FluidBox's WebSearch broker."""
import os

import pplx_srch_sdk as sdk


def report(hits):
    if not hits:
        return "No web results found."
    sections = []
    for rank, hit in enumerate(hits, 1):
        sections.append(f"{rank}. {hit.title or hit.url}\n{hit.url}\n{hit.snippet or ''}".rstrip())
    return "\n\n".join(sections)


if __name__ == "__main__":
    print(report(sdk.search.web(os.environ["FLUIDBOX_TASK"], limit=5)))
