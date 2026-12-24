import { mockConvertFileSrc } from "@tauri-apps/api/mocks";
import { expect, test } from "vitest";
import { thumbUrl } from "./api";

// The two policies in tauri.conf.json allow both forms (src/shell/mod.rs has the test).
test("the address of a thumbnail has the form that the web view of the system serves", () => {
    expect(thumbUrl(620, 3)).toBe("http://thumb.localhost/620?v=3");
    mockConvertFileSrc("linux");
    expect(thumbUrl(620, 3)).toBe("thumb://localhost/620?v=3");
});
