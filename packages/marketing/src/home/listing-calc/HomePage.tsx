import { DesktopDemo } from "./DesktopDemo";
import { HeroSurfaceShowcase } from "./HeroSurfaceShowcase";
import { HomeShell, type HomePageProps } from "./HomeShell";
import { PileHero } from "./pile/PileHero";
import "./pile/hero.css";

export function HomePage(props: HomePageProps) {
  return (
    <HomeShell theme={props.theme}>
      <div className="product-tour">
        <PileHero theme={props.theme} />
        <HeroSurfaceShowcase theme={props.theme} desktop={<DesktopDemo {...props} />} />
      </div>
    </HomeShell>
  );
}
