import { describe, expect, test } from "bun:test";
import { parsePobText, stripPobText } from "../src/lib/pobtext";
import { NodeIndex, parseTree } from "../src/lib/tree/model";

describe("PoB Redux frontend rendering contracts", () => {
  test("parsePobText parses ^xRRGGBB gem colors cleanly and never leaks raw #hex prefixes", () => {
    const spans = parsePobText("^xE05050Infernal Legion III");
    expect(spans).toHaveLength(1);
    expect(spans[0].text).toBe("Infernal Legion III");
    expect(spans[0].color).not.toBeNull();
    expect(stripPobText("^x5A96E8Dialla's Desire")).toBe("Dialla's Desire");
    // Regression guard: raw CSS hex would render literally in <PobText>
    expect(parsePobText("#d4af37Abiding Hex")[0].text).toBe("#d4af37Abiding Hex");
  });

  test("parseTree assigns clickable/hoverable radii (n.r > 0) in wireframe mode without sprite sheets", () => {
    const raw = {
      nodes: {
        "100": {
          skill: 100,
          name: "Test Notable",
          icon: "",
          stats: ["+10% to Fire Resistance"],
          group: 1,
          orbit: 1,
          orbitIndex: 0,
          connections: [{ id: 101, orbit: 0 }],
          isNotable: true,
        },
        "101": {
          skill: 101,
          name: "Test Small",
          icon: "",
          stats: ["+5 to Intelligence"],
          group: 1,
          orbit: 1,
          orbitIndex: 1,
          connections: [{ id: 100, orbit: 0 }],
        },
      },
      groups: [null, { x: 0, y: 0, orbits: [1], nodes: [100, 101] }],
      constants: {
        orbitRadii: [0, 82],
        skillsPerOrbit: [1, 6],
        orbitAnglesByOrbit: [[0], [0, 1, 2, 3, 4, 5]],
      },
      classes: [],
      nodeOverlay: {
        Normal: { alloc: "a", path: "b", unalloc: "c" },
        Notable: { alloc: "a", path: "b", unalloc: "c" },
      },
      min_x: -500,
      min_y: -500,
      max_x: 500,
      max_y: 500,
    };
    const model = parseTree("0_5", JSON.stringify(raw));
    const n100 = model.nodes.get(100)!;
    const n101 = model.nodes.get(101)!;
    expect(n100.r).toBeGreaterThan(0);
    expect(n101.r).toBeGreaterThan(0);
    const idx = new NodeIndex(model.nodes.values());
    expect(idx.nearest(n100.x, n100.y)?.id).toBe(100);
    expect(idx.nearest(n101.x, n101.y)?.id).toBe(101);
  });
});
