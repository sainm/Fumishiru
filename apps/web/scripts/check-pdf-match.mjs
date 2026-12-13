import assert from "node:assert/strict";
import { findQuote } from "../src/pdf/findQuote.ts";
const page = "第一：住所。第二：住所。";
assert.equal(findQuote(page, "住所", "第二：", "。"), page.lastIndexOf("住所"));
assert.equal(findQuote(page, "住所", "", ""), -1);
assert.equal(findQuote(page, "第一", "", ""), 0);
assert.equal(findQuote("A".repeat(120), "A".repeat(120) + "Z", "", ""), -1);
