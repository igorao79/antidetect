import { useScrollReveal } from "../hooks/use-scroll-reveal";
import { Automation } from "../sections/Automation";
import { Closing } from "../sections/Closing";
import { Features } from "../sections/Features";
import { Hero } from "../sections/Hero";
import { Iphone } from "../sections/Iphone";
import { Team } from "../sections/Team";
import { Why } from "../sections/Why";

export function HomePage() {
  useScrollReveal();

  return (
    <>
      <Hero />
      <Why />
      <Features />
      <Team />
      <Automation />
      <Iphone />
      <Closing />
    </>
  );
}
