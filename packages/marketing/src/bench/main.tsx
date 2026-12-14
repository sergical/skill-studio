import { mountPage } from "../mount-page";
import { setupThemeToggle } from "../site-theme";
import { BenchPage } from "./BenchPage";
import "./bench.css";

mountPage(<BenchPage />);
setupThemeToggle();
