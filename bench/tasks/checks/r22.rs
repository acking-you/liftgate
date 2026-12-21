use liftgate_types::provider::ProviderRouteSpec as S;
fn cases(i:u8)->bool{
 let render=|s:&str|S::parse(s).unwrap().to_route_segment();
 match i{
  0=>render("  openai @ passthrough ")=="openai@passthrough",
  1=>render("RoUte:coding @ passthrough ")=="route:coding@passthrough"&&S::parse("route:coding").unwrap().provider().is_none(),
  2=>render(" @passthrough")=="@passthrough"&&S::parse(" @passthrough").unwrap().target.is_none(),
  3=>["","  "," openai@ ","@","@wrong","route:","@passthrough@passthrough","a/b"].iter().all(|t|S::parse(t).is_none()),
  4=>{let p=S::parse(" custom-1 ").unwrap();p.provider().unwrap().as_str()=="custom-1"&&p.optimization.is_none()},
  _=>["route:main","route:main@passthrough","@passthrough","agy","abc@passthrough"].iter().all(|s|render(&render(s))==*s)
 }
}
