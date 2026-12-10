import {
  CompassIcon,
  GlobeIcon,
  LockIcon,
  PhoneIcon,
} from "../components/Icons";
import { useSite } from "../context";

export function ComingSoon() {
  const { t } = useSite();

  return (
    <div className="coming-soon">
      <div className="iphone-stage" aria-hidden="true">
        <div className="iphone-frame reveal-rise">
          <div className="iphone-screen">
            <div className="iphone-top">
              <div className="iphone-island" />
              <div className="iphone-status">
                <span>9:41</span>
                <span>5G</span>
              </div>
            </div>
            <div className="iphone-content">
              <span className="iphone-label">{t.soon.title}</span>
              <div className="qr-tile">
                <img
                  src="/assets/owl.svg"
                  alt=""
                  className="coming-owl"
                  width={54}
                  height={54}
                  loading="lazy"
                />
              </div>
              <span className="iphone-caption">{t.soon.caption}</span>
            </div>
          </div>
        </div>
      </div>

      <div>
        <p className="coming-kicker">{t.soon.kicker}</p>
        <h3 className="card-title-row coming-title">
          <PhoneIcon className="icon-16" />
          {t.soon.title}
        </h3>
        <ul className="coming-list">
          <li>
            <LockIcon className="icon-20" />
            {t.soon.profiles}
          </li>
          <li>
            <GlobeIcon className="icon-20" />
            {t.soon.proxy}
          </li>
          <li>
            <CompassIcon className="icon-20" />
            {t.soon.engine}
          </li>
        </ul>
      </div>
    </div>
  );
}
