import { Automation } from "../sections/Automation";
import { Environment } from "../sections/Environment";
import { Features } from "../sections/Features";
import { Hero } from "../sections/Hero";
import { Team } from "../sections/Team";

export function HomePage() {
  return (
    <>
      <Hero />
      <Features />
      <Environment />
      <Team />
      <Automation />
    </>
  );
}
