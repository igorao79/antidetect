import { spawnSync } from "node:child_process";
import {
  chmodSync,
  existsSync,
  mkdirSync,
  mkdtempSync,
  readFileSync,
  rmSync,
  statSync,
  writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

const SCRIPT = join(process.cwd(), "../src-tauri/src/workspace_deploy.sh");

/** What the installer finds on a machine whose nginx already serves sites. */
const STUBS: Record<string, string> = {
  docker: `case "$*" in
  *owner-link*) echo "owl://join?server=x&code=y" ;;
  *"--profile https ps -q caddy"*) cat "$ROOT/caddy" 2> /dev/null ;;
esac`,
  ss: `echo "LISTEN 0 511 0.0.0.0:80 users:((\\"$(cat "$ROOT/holder")\\",pid=1,fd=6))"`,
  // Refuses a configuration that carries the word "broken".
  nginx: `! grep -rqs broken "$ROOT/etc/nginx"`,
  certbot: `[ "$1" = plugins ] && { echo nginx; exit 0; }
[ ! -e "$ROOT/no-certificate" ] || exit 1
echo "# certbot was here" >> "$ROOT/etc/nginx/sites-available/owl-server.conf"`,
  systemctl: `echo "$*" >> "$ROOT/systemctl.log"`,
};

describe("the server installer beside a working nginx", () => {
  let root: string;
  const path = (name: string) => join(root, name);
  const site = () => path("etc/nginx/sites-available/owl-server.conf");
  const enabled = () => path("etc/nginx/sites-enabled/owl-server.conf");

  beforeEach(() => {
    root = mkdtempSync(join(tmpdir(), "owl-deploy-"));
    for (const folder of [
      "bin",
      "opt",
      "etc/nginx/sites-available",
      "etc/nginx/sites-enabled",
    ]) {
      mkdirSync(path(folder), { recursive: true });
    }
    writeFileSync(path("holder"), "nginx");
    writeFileSync(path("etc/os-release"), 'ID=ubuntu\nPRETTY_NAME="Ubuntu"\n');
    for (const [name, body] of Object.entries(STUBS)) {
      writeFileSync(path(`bin/${name}`), `#!/bin/bash\n${body}\n`);
      chmodSync(path(`bin/${name}`), 0o755);
    }
    // The installer names whole paths; here they are under the test's folder.
    const script = readFileSync(SCRIPT, "utf8")
      .replaceAll("/etc/os-release", path("etc/os-release"))
      .replaceAll("/opt/owl-server", path("opt/owl-server"))
      .replaceAll("/etc/nginx", path("etc/nginx"));
    writeFileSync(path("deploy.sh"), script);
  });
  afterEach(() => rmSync(root, { recursive: true, force: true }));

  const install = (domain: string) => {
    mkdirSync(path("bundle/donut-sync"), { recursive: true });
    spawnSync("tar", ["-cf", path("owl.tar"), "-C", path("bundle"), "."]);
    const ran = spawnSync(
      "bash",
      [path("deploy.sh"), path("owl.tar"), `https://${domain}`, domain, "Team"],
      {
        encoding: "utf8",
        env: { PATH: `${path("bin")}:/usr/bin:/bin:/usr/sbin`, ROOT: root },
      },
    );
    return { code: ran.status, said: ran.stdout };
  };

  it("adds a site and prints the owner's link", () => {
    expect(install("owl.example.com")).toEqual({
      code: 0,
      said: expect.stringContaining("OWL_LINK owl://join?server=x&code=y"),
    });
    expect(readFileSync(enabled(), "utf8")).toContain(
      "server_name owl.example.com;",
    );
  });

  it("keeps certbot's lines on an update, and moves to a new domain", () => {
    install("owl.example.com");
    install("owl.example.com");
    expect(readFileSync(site(), "utf8").match(/certbot/g)).toHaveLength(2);
    expect(install("new.example.com").code).toBe(0);
    const moved = readFileSync(site(), "utf8");
    expect(moved).toContain("server_name new.example.com;");
    expect(moved).not.toContain("owl.example.com");
    expect(existsSync(`${site()}.before`)).toBe(false);
  });

  it("leaves a working server's site alone when another site is broken", () => {
    install("owl.example.com");
    const before = readFileSync(site(), "utf8");
    writeFileSync(path("etc/nginx/sites-enabled/shop.conf"), "broken");
    const { code, said } = install("owl.example.com");
    expect({ code, said }).toEqual({
      code: 7,
      said: expect.stringContaining("OWL_ERROR nginx_config"),
    });
    expect(readFileSync(enabled(), "utf8")).toBe(before);
  });

  it.each([
    ["the same domain", "owl.example.com"],
    ["a new domain", "new.example.com"],
  ])("keeps the site it had when %s gets no certificate", (_, domain) => {
    install("owl.example.com");
    const before = readFileSync(site(), "utf8");
    writeFileSync(path("no-certificate"), "");
    expect(install(domain)).toEqual({
      code: 8,
      said: expect.stringContaining("OWL_ERROR certificate"),
    });
    expect(readFileSync(enabled(), "utf8")).toBe(before);
  });

  it("refuses ports another container holds, and updates its own", () => {
    writeFileSync(path("holder"), "docker-proxy");
    expect(install("owl.example.com")).toEqual({
      code: 6,
      said: "OWL_ERROR ports_busy docker\n",
    });
    writeFileSync(path("caddy"), "3f2a\n");
    expect(install("owl.example.com").code).toBe(0);
    const settings = path("opt/owl-server/donut-sync/.env");
    expect(statSync(settings).mode & 0o777).toBe(0o600);
    expect(existsSync(site())).toBe(false);
  });

  it("leaves nothing in nginx after a first install without a certificate", () => {
    writeFileSync(path("no-certificate"), "");
    expect(install("owl.example.com").code).toBe(8);
    expect(existsSync(site())).toBe(false);
    expect(existsSync(enabled())).toBe(false);
  });
});
